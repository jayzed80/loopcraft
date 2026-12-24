//! The bar map: where the bars and beats of the song lie when its time signature changes along it.
//!
//! The project's own signature (`beats_per_bar`, `beat_unit`) is in force from tick 0; a marker of
//! the kind [`MarkerKind::Signature`] puts another in force from its tick on, which is a bar line of
//! the one before it (one at tick 0 opens that arrangement in its own). Everything that speaks of a place in the *song* (the playlist's ruler and
//! snap, the transport's read-out, the metronome, MIDI files) asks [`Project::bars`]. A *pattern* is
//! written in the base metre, wherever its clips lie: the channel rack and the piano roll keep to
//! [`Project::bar_ticks`] and [`Project::beat_ticks`].
//!
//! Nothing is kept in the project: a caller that asks often builds the map once (a frame, a staged
//! project) and asks that. A project without signature markers builds it without allocating.

use crate::{BEAT_UNITS, MAX_TICK, Marker, MarkerKind, PPQ, Project, Tick};

/// A stretch of the song in one time signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Section {
    /// Where it takes effect: a bar line.
    pub tick: Tick,
    /// The number of its first bar, counted from 0.
    pub bar: u32,
    /// The signature: `beats` beats of the note value `unit`.
    pub beats: u32,
    pub unit: u32,
    /// Ticks a beat and ticks a bar.
    pub beat: Tick,
    pub len: Tick,
}

impl Section {
    fn new(tick: Tick, bar: u32, beats: u32, unit: u32) -> Section {
        let (beats, unit) = (beats.clamp(1, 32), if BEAT_UNITS.contains(&unit) { unit } else { 4 });
        let beat = PPQ * 4 / unit;
        Section { tick, bar, beats, unit, beat, len: beat * beats }
    }

    /// The section a signature marker at `tick` opens after this one, which that tick is a bar line of.
    fn then(&self, tick: Tick, marker: &Marker) -> Section {
        Section::new(tick, self.bar_of(tick), marker.numerator, marker.denominator)
    }

    fn into(&self, tick: Tick) -> Tick {
        tick.saturating_sub(self.tick)
    }

    /// The number (from 0) of the bar `tick` lies in, were this section to last that long.
    pub fn bar_of(&self, tick: Tick) -> u32 {
        self.bar.saturating_add(self.into(tick) / self.len)
    }

    /// How far into its bar `tick` lies.
    pub fn offset(&self, tick: Tick) -> Tick {
        self.into(tick) % self.len
    }

    /// The bar line at or before `tick`.
    pub fn floor(&self, tick: Tick) -> Tick {
        tick.max(self.tick) - self.offset(tick)
    }

    /// The bar line at or after `tick`.
    pub fn ceil(&self, tick: Tick) -> Tick {
        self.tick.saturating_add(self.into(tick).div_ceil(self.len).saturating_mul(self.len))
    }
}

/// The bar map of a project ([`Project::bars`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bars {
    /// The project's own signature: the metre patterns are written in, and the song's from tick 0
    /// unless a change at tick 0 opens the arrangement in another.
    pub base: Section,
    /// The sections the signature markers open, in order.
    changes: Vec<Section>,
}

impl Default for Bars {
    fn default() -> Self {
        Bars { base: Section::new(0, 0, 4, 4), changes: Vec::new() }
    }
}

impl Bars {
    fn last(&self) -> Section {
        self.changes.last().copied().unwrap_or(self.base)
    }

    /// Every section, from the start of the song: the base only when no change opens it.
    pub fn sections(&self) -> impl Iterator<Item = &Section> {
        let opened = self.changes.first().is_some_and(|s| s.tick == 0);
        std::iter::once(&self.base).chain(&self.changes).skip(usize::from(opened))
    }

    /// The section in force at `tick`.
    pub fn at(&self, tick: Tick) -> &Section {
        self.changes.iter().rev().find(|s| s.tick <= tick).unwrap_or(&self.base)
    }

    /// The snap lines enclosing a tick. Each signature section starts a fresh grid.
    pub fn grid_lines(&self, tick: Tick, cell: impl FnOnce(&Section) -> Tick) -> (Tick, Tick) {
        let (prior, later) = self.changes.split_at(self.changes.partition_point(|s| s.tick <= tick));
        let section = prior.last().unwrap_or(&self.base);
        let cell = cell(section).max(1);
        let before = tick - section.into(tick) % cell;
        let after = before.saturating_add(cell);
        (before, later.first().map_or(after, |s| after.min(s.tick)))
    }

    /// The tick bar `bar` (from 0) starts at.
    pub fn bar_tick(&self, bar: u32) -> Tick {
        let s = self.changes.iter().rev().find(|s| s.bar <= bar).unwrap_or(&self.base);
        s.tick.saturating_add((bar - s.bar).saturating_mul(s.len))
    }

    /// The bar, the beat in it and the ticks into that beat at `tick`, each counted from 0.
    pub fn locate(&self, tick: Tick) -> (u32, u32, Tick) {
        let s = self.at(tick);
        (s.bar_of(tick), s.offset(tick) / s.beat, s.offset(tick) % s.beat)
    }

    /// The bar line at or before `tick`.
    pub fn floor(&self, tick: Tick) -> Tick {
        self.at(tick).floor(tick)
    }

    /// The bar line at or after `tick`. (A section ends on a bar line of its own, so this never
    /// steps over the start of the next.)
    pub fn ceil(&self, tick: Tick) -> Tick {
        self.at(tick).ceil(tick)
    }

    /// The bar line after `tick`.
    pub fn next(&self, tick: Tick) -> Tick {
        self.ceil(tick.saturating_add(1))
    }

    /// The bar line before `tick` (the start of the song at it).
    pub fn prev(&self, tick: Tick) -> Tick {
        self.floor(tick.saturating_sub(1))
    }

    /// The bar line nearest to `tick`.
    pub fn round(&self, tick: Tick) -> Tick {
        let (before, after) = (self.floor(tick), self.ceil(tick));
        if tick - before < after.saturating_sub(tick) { before } else { after }
    }

    /// The bars it takes to reach `tick` from the start of the song, a begun one counting whole.
    pub fn count(&self, tick: Tick) -> u32 {
        self.at(tick).bar_of(self.ceil(tick))
    }

    /// The whole bars between two ticks, a begun one counting whole.
    pub fn span(&self, from: Tick, to: Tick) -> u32 {
        self.count(to).saturating_sub(self.at(from).bar_of(from))
    }
}

impl Marker {
    /// A change of time signature at `tick`, named after it ("7/8").
    pub fn signature(tick: Tick, numerator: u32, denominator: u32) -> Marker {
        Marker { tick, name: format!("{numerator}/{denominator}"), kind: MarkerKind::Signature, numerator, denominator, to: 0 }
    }
}

impl Project {
    /// The bar map of the song as it stands. Built on each call: keep it for the frame or block.
    pub fn bars(&self) -> Bars {
        self.bars_for(&self.markers)
    }

    /// The length of the bar at a single tick, without building a map on the audio thread.
    pub fn bar_len_at(&self, tick: Tick) -> Tick {
        let mut section = Section::new(0, 0, self.beats_per_bar, self.beat_unit);
        for marker in self.markers.iter().filter(|m| m.kind == MarkerKind::Signature) {
            let start = section.ceil(marker.tick);
            if start > tick {
                break;
            }
            section = section.then(start, marker);
        }
        section.len
    }

    /// The bar map for one arrangement's markers in the project's base signature.
    pub fn bars_for(&self, markers: &[Marker]) -> Bars {
        let mut bars = Bars { base: Section::new(0, 0, self.beats_per_bar, self.beat_unit), changes: Vec::new() };
        for marker in markers.iter().filter(|m| m.kind == MarkerKind::Signature) {
            // A marker off the bar line (a file not yet repaired) counts from the next one.
            let last = bars.last();
            let section = last.then(last.ceil(marker.tick), marker);
            // One at tick 0 opens this arrangement in its own metre; the base stays the patterns' one.
            match bars.changes.last_mut().filter(|same| section.tick == same.tick) {
                Some(same) => *same = section,
                None => bars.changes.push(section),
            }
        }
        bars
    }

    /// Brings the signature markers to what the bar map takes them for, after an edit to them or to
    /// the base signature, and answers with how many it changed: each is moved onto a bar line of
    /// the metre before it (it keeps its tick when that still is one, else moves to the next), and of
    /// two at one tick the later stays. One at the start of the song stays: the arrangement opens in it.
    pub fn settle_signatures(&mut self) -> usize {
        let is = |m: &Marker| m.kind == MarkerKind::Signature;
        if !self.markers.iter().any(is) {
            return 0;
        }
        self.markers.sort_by_key(|m| m.tick);
        let (mut last, mut fixed) = (self.bars().base, 0);
        for marker in self.markers.iter_mut().filter(|m| is(m)) {
            let at = Some(last.ceil(marker.tick)).filter(|at| *at <= MAX_TICK).unwrap_or_else(|| last.floor(marker.tick.min(MAX_TICK)));
            last = last.then(at, marker);
            let settled = (at, last.beats, last.unit);
            fixed += usize::from(settled != (marker.tick, marker.numerator, marker.denominator));
            (marker.tick, marker.numerator, marker.denominator) = settled;
        }
        self.markers.sort_by_key(|m| m.tick);
        // Of the signature markers at one tick the last is in force.
        let ticks: Vec<Tick> = self.markers.iter().filter(|m| is(m)).map(|m| m.tick).collect();
        let (mut nth, before) = (0, self.markers.len());
        self.markers.retain(|m| {
            if !is(m) {
                return true;
            }
            nth += 1;
            ticks.get(nth) != Some(&m.tick)
        });
        fixed + before - self.markers.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(changes: &[(Tick, u32, u32)]) -> Project {
        Project { markers: changes.iter().map(|&(tick, n, d)| Marker::signature(tick, n, d)).collect(), ..Project::default() }
    }

    #[test]
    fn bars_and_beats_follow_the_signature_in_force() {
        // Two bars of 4/4, two of 3/4, two of 7/8, then 4/4 again.
        let p = song(&[(768, 3, 4), (1344, 7, 8), (2016, 4, 4)]);
        let bars = p.bars();
        assert_eq!(
            bars.sections().map(|s| (s.tick, s.bar, s.len, s.beat)).collect::<Vec<_>>(),
            [(0, 0, 384, 96), (768, 2, 288, 96), (1344, 4, 336, 48), (2016, 6, 384, 96)]
        );
        assert_eq!((0..9).map(|bar| bars.bar_tick(bar)).collect::<Vec<_>>(), [0, 384, 768, 1056, 1344, 1680, 2016, 2400, 2784]);
        assert_eq!([0, 383, 767, 768, 1055, 1056, 1343, 1344, 1700, 2016, 2500].map(|t| bars.locate(t).0), [0, 0, 1, 2, 2, 3, 3, 4, 5, 6, 7]);
        assert_eq!((bars.locate(1056 + 200), bars.locate(1680 + 50)), ((3, 2, 8), (5, 1, 2)), "bar, beat, ticks into the beat");
        assert_eq!((bars.floor(1100), bars.ceil(1100), bars.ceil(1056), bars.round(1100), bars.round(1300)), (1056, 1344, 1056, 1056, 1344));
        assert_eq!((bars.next(768), bars.prev(768), bars.next(1343), bars.prev(0), bars.prev(1345)), (1056, 384, 1344, 0, 1344));
        assert_eq!((bars.count(0), bars.count(1), bars.count(768), bars.count(2017), bars.span(768, 2016), bars.span(800, 1100)), (0, 1, 2, 7, 4, 2));
        assert_eq!((bars.at(1343).unit, bars.at(1344).unit, bars.at(u32::MAX).len), (4, 8, 384));
        for tick in [0, 767, 768, 1343, 1344, 2015, 2016, 2500] {
            assert_eq!(p.bar_len_at(tick), bars.at(tick).len);
        }
        // Without markers it is the project's one signature, and nothing is allocated for it.
        let plain = Project { beats_per_bar: 6, beat_unit: 8, ..Project::default() }.bars();
        assert_eq!((plain.sections().count(), plain.base.len, plain.base.beat, plain.locate(300), plain.changes.capacity()), (1, 288, 48, (1, 0, 12), 0));
        assert_eq!((plain.bar_tick(u32::MAX), plain.ceil(u32::MAX), plain.count(u32::MAX)), (u32::MAX, u32::MAX, plain.count(u32::MAX)), "nothing overflows");
    }

    #[test]
    fn signature_markers_settle_on_bar_lines() {
        // Off the bar line: forward to the next one of the metre before, and those after re-flow.
        let mut p = song(&[(700, 3, 4), (1344, 7, 8)]);
        assert_eq!(p.bars().sections().map(|s| s.tick).collect::<Vec<_>>(), [0, 768, 1344], "the map already counts from the next bar line");
        assert_eq!((p.settle_signatures(), p.markers.iter().map(|m| m.tick).collect::<Vec<_>>()), (1, vec![768, 1344]));
        assert_eq!(p.settle_signatures(), 0, "settled once is settled");
        // Without the first, the second is no longer on a bar line (1344 is 3.5 bars of 4/4): on to 1536.
        p.markers.remove(0);
        assert_eq!((p.settle_signatures(), p.markers[0].tick, p.bars().locate(1536)), (1, 1536, (4, 0, 0)));
        // Two at one bar: the later stays. One at the start opens the arrangement; patterns keep the base.
        let mut p = song(&[(0, 5, 4), (760, 3, 4), (960, 6, 8), (960, 2, 2)]);
        p.markers.push(Marker { tick: 100, name: "Verse".into(), ..Marker::default() });
        assert_eq!(p.settle_signatures(), 3, "one moved, two doubled");
        assert_eq!(p.markers.iter().map(|m| (m.tick, m.name.as_str())).collect::<Vec<_>>(), [(0, "5/4"), (100, "Verse"), (960, "2/2")]);
        assert_eq!((p.beats_per_bar, p.beat_unit, p.bars().base.len, p.bars().locate(960)), (4, 4, 384, (2, 0, 0)));
        assert_eq!(p.bars().sections().map(|s| (s.tick, s.len)).collect::<Vec<_>>(), [(0, 480), (960, 384)]);
        // What no signature is becomes one; at the end of time it steps back onto a bar line.
        let mut p = song(&[(MAX_TICK, 99, 3)]);
        assert_eq!(p.settle_signatures(), 1);
        assert_eq!((p.markers[0].tick, p.markers[0].numerator, p.markers[0].denominator), (MAX_TICK - MAX_TICK % 384, 32, 4));
        // An old marker loads plain, and a plain project writes no signature fields.
        let json = serde_json::to_string(&Marker::default()).unwrap();
        assert!(!json.contains("numerator") && serde_json::from_str::<Marker>(&json).unwrap() == Marker::default(), "{json}");
        assert_eq!(serde_json::from_str::<Marker>(&serde_json::to_string(&Marker::signature(768, 7, 8)).unwrap()).unwrap(), Marker::signature(768, 7, 8));
    }
}
