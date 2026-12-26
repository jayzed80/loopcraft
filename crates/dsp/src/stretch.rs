//! Offline time-stretching by WSOLA (waveform-similarity overlap-add; Verhelst and Roelands, "An
//! overlap-add technique based on waveform similarity", ICASSP 1993). Hann-windowed grains are laid
//! down one hop apart; each is read from near where the ratio puts it in the input, nudged to where
//! the input best continues the grain before it, so periods stay whole and the pitch stays put.

use crate::{AudioBuffer, onsets};

/// Ratios beyond this (or below its inverse) are clamped; a ratio that is not a number is 1.
pub const MAX_RATIO: f64 = 16.0;
/// The longest result, as the decoder caps the longest file.
const MAX_FRAMES: usize = 1 << 28;
/// Half a grain, in seconds: long enough to hold a period of a bass note.
const HOP_SECS: f64 = 0.02;
/// Half a grain of the rhythmic stretch: short, so that what is stretched fits between two hits.
const SHORT_HOP_SECS: f64 = 0.01;
/// The first pass of the similarity search looks at every `COARSE`th offset and sample.
const COARSE: usize = 4;
/// What the rhythmic stretch plays as it is around a transient, in seconds before and after it,
/// and how long after it the attack is taken to last: no other grain reads from there.
const KEPT_SECS: (f64, f64) = (0.005, 0.02);
const ATTACK_SECS: f64 = 0.01;
/// Onsets weaker than this share of the strongest are stretched like the rest.
const TRANSIENT: f32 = 0.1;
/// No grain is read from further out than this, whatever the map says.
const FAR: i64 = 1 << 40;

/// What a stretch is best at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Quality {
    /// Long grains everywhere: periods stay whole, hits are smeared at large ratios.
    #[default]
    Tonal,
    /// Transients (see [`onsets`]) are copied through as they are and what lies between them is
    /// stretched, in short grains: drums keep their attack, low held notes may flutter.
    Rhythmic,
}

/// A transient the rhythmic stretch keeps: the output frames whose grains are read as they are
/// and their middle, how far the input lies from the output there, and the input frames no other
/// grain reads.
struct Kept {
    out: (i64, i64),
    centre: i64,
    shift: i64,
    attack: (i64, i64),
}

/// `input` made `ratio` times as long at the same pitch.
pub fn stretch(input: &AudioBuffer, ratio: f64, quality: Quality) -> AudioBuffer {
    let ratio = held(ratio);
    warp(input, stretched_frames(input.frames(), ratio), quality, |write| write / ratio)
}

/// How many frames [`stretch`] makes of `frames` at `ratio`.
pub fn stretched_frames(frames: usize, ratio: f64) -> usize {
    ((frames as f64 * held(ratio)).round() as usize).min(MAX_FRAMES)
}

/// A ratio in the range [`stretch`] works in.
fn held(ratio: f64) -> f64 {
    if ratio.is_finite() { ratio.clamp(1.0 / MAX_RATIO, MAX_RATIO) } else { 1.0 }
}

/// `input` `semitones` higher (or lower) and as long: stretched by the pitch factor, then read that
/// much faster with the windowed-sinc resampler. The rate it is read at is held to a whole 25 Hz,
/// which keeps the resampler's table of taps small: the pitch is within a cent of what was asked.
pub fn pitch(input: &AudioBuffer, semitones: f32, quality: Quality) -> AudioBuffer {
    let rate = input.sample_rate;
    let factor = if semitones.is_finite() { 2f64.powf(f64::from(semitones.clamp(-48.0, 48.0)) / 12.0) } else { 1.0 };
    let read = ((f64::from(rate) * factor / 25.0).round() * 25.0).clamp(1.0, f64::from(u32::MAX)) as u32;
    if rate == 0 || read == rate || input.frames() == 0 {
        return input.clone();
    }
    let mut out = stretch(input, f64::from(read) / f64::from(rate), quality);
    out.sample_rate = read;
    let mut out = crate::resample(&out, rate);
    for channel in &mut out.channels {
        channel.resize(input.frames(), 0.0);
    }
    out
}

/// `len` frames of `input` at its own pitch with the time bent: `source` says which input frame
/// belongs at an output frame, and must not run backwards. A straight line is a plain stretch.
pub fn warp(input: &AudioBuffer, len: usize, quality: Quality, source: impl Fn(f64) -> f64) -> AudioBuffer {
    let (frames, len, rate) = (input.frames(), len.min(MAX_FRAMES), f64::from(input.sample_rate));
    let secs = if quality == Quality::Rhythmic { SHORT_HOP_SECS } else { HOP_SECS };
    // A whole number of coarse steps, so that the search always tries the unmoved grain.
    let hop = ((rate * secs) as usize).clamp(64, 4096) / (2 * COARSE) * (2 * COARSE);
    let (step, reach) = (hop as i64, (hop / 2) as i64);
    let window: Vec<f32> = (0..2 * hop).map(|i| 0.5 - 0.5 * (std::f32::consts::PI * i as f32 / hop as f32).cos()).collect();
    let belongs = |write: i64| (source(write as f64).round() as i64).clamp(-FAR, FAR);

    let kept: Vec<Kept> = if quality == Quality::Rhythmic {
        // Where a transient lands in the output: the map read backwards, by halving.
        let halve = |(lo, hi): (f64, f64), frame: f64| if source((lo + hi) / 2.0) < frame { ((lo + hi) / 2.0, hi) } else { (lo, (lo + hi) / 2.0) };
        let lands = |frame: i64| (0..48).fold((0.0, len as f64), |range, _| halve(range, frame as f64)).1.round() as i64;
        let span = |secs: f64| (rate * secs) as i64;
        let found = onsets(input).into_iter().filter(|o| o.strength >= TRANSIENT).map(|o| o.frame as i64);
        found
            .map(|at| (at, lands(at)))
            .map(|(at, centre)| Kept {
                out: (centre - span(KEPT_SECS.0), centre + span(KEPT_SECS.1)),
                centre,
                shift: at - centre,
                attack: (at - span(KEPT_SECS.0), at + span(ATTACK_SECS)),
            })
            .collect()
    } else {
        Vec::new()
    };

    // The search listens to all channels at once and moves them together.
    let mono: Vec<f32> = (0..frames).map(|i| input.channels.iter().filter_map(|c| c.get(i)).sum()).collect();
    let at = |i: i64| usize::try_from(i).ok().and_then(|i| mono.get(i)).copied().unwrap_or(0.0);
    let unlike = |a: i64, b: i64, every: usize| (0..step).step_by(every).map(|i| (at(a + i) - at(b + i)).powi(2)).sum::<f32>();

    let mut out = vec![vec![0.0f32; len]; input.channels.len()];
    // The first grain is centred on the first frame, so the result starts as the input does.
    let mut read = -step;
    for grain in 0..=len.div_ceil(hop) {
        let write = (grain as i64 - 1) * step;
        // A grain that reaches into what is kept of a transient is read as it is; of two, the nearer's.
        let whole = kept.iter().filter(|k| write + 2 * step > k.out.0 && write < k.out.1).min_by_key(|k| (write + step - k.centre).abs());
        if let Some(k) = whole.filter(|_| grain > 0) {
            read = write + k.shift;
        } else if grain > 0 {
            // Where the last grain would carry on, and where the map says this one belongs.
            let (natural, nominal) = (read + step, belongs(write));
            // The offset in `range` whose hop is most like the natural one; the smallest of equals.
            let best = |range: std::ops::RangeInclusive<i64>, every: usize| {
                let scored = range.step_by(every).map(|offset| (unlike(nominal + offset, natural, every), offset));
                scored.min_by(|a, b| a.0.total_cmp(&b.0).then(a.1.abs().cmp(&b.1.abs()))).map_or(0, |(_, offset)| offset)
            };
            let near = best(-reach..=reach, COARSE);
            read = nominal + best(near - (COARSE as i64 - 1)..=near + (COARSE as i64 - 1), 1);
            // A stretched grain stays out of the attacks: it ends before one ahead and starts after one behind.
            for k in kept.iter().filter(|k| nominal + 2 * step > k.attack.0 - reach && nominal < k.attack.1 + reach) {
                if read + 2 * step > k.attack.0 && read < k.attack.1 {
                    read = if nominal + step < k.attack.0 { k.attack.0 - 2 * step } else { k.attack.1 };
                }
            }
        }
        for (source, mixed) in input.channels.iter().zip(&mut out) {
            for (i, gain) in (0..).zip(&window) {
                let (Ok(from), Ok(to)) = (usize::try_from(read + i), usize::try_from(write + i)) else { continue };
                if let (Some(s), Some(m)) = (source.get(from), mixed.get_mut(to)) {
                    *m += s * gain;
                }
            }
        }
    }
    AudioBuffer { sample_rate: input.sample_rate, channels: out }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 8000;

    fn sine(hz: f32, frames: usize) -> AudioBuffer {
        let wave = |phase: f32| (0..frames).map(|i| (i as f32 * hz * std::f32::consts::TAU / RATE as f32 + phase).sin() * 0.5).collect();
        AudioBuffer { sample_rate: RATE, channels: vec![wave(0.0), wave(1.0)] }
    }

    /// The frequency of the middle half of the left side, from its rising zero crossings.
    fn pitch(buf: &AudioBuffer) -> f32 {
        let middle = &buf.channels[0][buf.frames() / 4..buf.frames() * 3 / 4];
        middle.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count() as f32 * RATE as f32 / middle.len() as f32
    }

    #[test]
    fn stretching_changes_the_length_and_keeps_the_pitch() {
        let input = sine(440.0, 8000);
        for ratio in [0.5, 0.8, 1.25, 2.0] {
            let out = stretch(&input, ratio, Quality::Tonal);
            assert_eq!((out.sample_rate, out.channels.len(), out.frames()), (RATE, 2, (8000.0 * ratio) as usize), "ratio {ratio}");
            assert!((pitch(&out) / 440.0 - 1.0).abs() < 0.02, "ratio {ratio} plays {} Hz", pitch(&out));
            // No holes and no pile-ups where the grains meet.
            let level = |from: usize| out.channels[1][from..from + 400].iter().map(|s| s * s).sum::<f32>() / 400.0;
            for from in (400..out.frames() - 800).step_by(400) {
                assert!((0.08..0.18).contains(&level(from)), "ratio {ratio}: mean square {} at {from}", level(from));
            }
            assert!(out.peak() < 0.75);
        }
    }

    /// Two seconds at 120 BPM, a kick on every beat and a hat between them, and where each hit starts.
    fn drums() -> (AudioBuffer, Vec<usize>) {
        const RATE: usize = 22050;
        let (mut x, mut noise) = (vec![0.0f32; 2 * RATE], crate::Noise(7));
        let hits: Vec<usize> = (0..8).map(|eighth| 300 + eighth * RATE / 4).collect();
        for (eighth, &at) in hits.iter().enumerate() {
            for (t, s) in x.iter_mut().skip(at).take(RATE / 5).enumerate() {
                let secs = t as f32 / RATE as f32;
                // The kick rises in 3 ms and falls from 150 to 50 Hz; the hat is noise that rises in 1 ms.
                let kick =
                    (secs / 0.003).min(1.0) * (-secs / 0.04).exp() * (std::f32::consts::TAU * (50.0 * secs + 3.0 * (1.0 - (-secs / 0.03).exp()))).sin() * 0.9;
                let hat = (secs / 0.001).min(1.0) * (-secs / 0.015).exp() * noise.next() * 0.5;
                *s += if eighth % 2 == 0 { kick } else { hat };
            }
        }
        (AudioBuffer { sample_rate: RATE as u32, channels: vec![x] }, hits)
    }

    /// The frames the hit near `at` takes from a tenth to nine tenths of its peak.
    fn rise(buf: &AudioBuffer, at: usize) -> f32 {
        let around = (buf.sample_rate as usize) * 3 / 100;
        let near = &buf.channels[0][at.saturating_sub(around)..(at + around).min(buf.frames())];
        let peak = near.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let first = |share: f32| near.iter().position(|s| s.abs() >= peak * share).unwrap() as f32;
        first(0.9) - first(0.1)
    }

    #[test]
    fn the_rhythmic_stretch_keeps_the_attack_of_every_hit_and_the_tonal_one_does_not() {
        let (input, hits) = drums();
        for ratio in [1.5, 0.75] {
            // How far the worst hit's rise time is from what it was, as a share of that.
            let off = |quality: Quality| {
                let out = stretch(&input, ratio, quality);
                assert_eq!(out.frames(), (input.frames() as f64 * ratio) as usize);
                let changes = hits.iter().map(|&at| (rise(&out, (at as f64 * ratio).round() as usize) / rise(&input, at) - 1.0).abs());
                changes.fold(0.0, f32::max)
            };
            let (rhythmic, tonal) = (off(Quality::Rhythmic), off(Quality::Tonal));
            println!("ratio {ratio}: rhythmic {rhythmic}, tonal {tonal}");
            assert!(rhythmic < 0.2 && tonal > 2.0 * rhythmic.max(0.1), "ratio {ratio}: rhythmic {rhythmic}, tonal {tonal}");
        }
    }

    #[test]
    fn a_bent_map_puts_every_part_where_it_says() {
        // A sine whose second half is to take twice as long: 4000 frames, then 4000 over 8000.
        let bent = |at: f64| if at < 4000.0 { at } else { 4000.0 + (at - 4000.0) / 2.0 };
        let input = sine(440.0, 8000);
        let out = warp(&input, 12000, Quality::Tonal, bent);
        assert_eq!(out.frames(), 12000);
        assert!((pitch(&out) / 440.0 - 1.0).abs() < 0.02, "{} Hz", pitch(&out));
        for (a, b) in out.channels[0][..3800].iter().zip(&input.channels[0]) {
            assert!((a - b).abs() < 1e-4, "the straight part is the input: {a} != {b}");
        }
        // A click in the bent part lands where the map has it: to the frame when it is kept as a transient.
        let mut clicked = AudioBuffer { sample_rate: RATE, channels: vec![vec![0.0; 8000]] };
        clicked.channels[0][6000..6040].iter_mut().enumerate().for_each(|(i, s)| *s = if i % 2 == 0 { 0.8 } else { -0.8 });
        for (quality, within) in [(Quality::Tonal, 400), (Quality::Rhythmic, 2)] {
            let out = warp(&clicked, 12000, quality, bent);
            let first = out.channels[0].iter().position(|s| s.abs() > 0.4).unwrap();
            assert!(first.abs_diff(8000) <= within, "{quality:?}: the click is at {first}");
        }
        // A map that is not a number, or runs off anywhere, is survived.
        for bad in [f64::NAN, f64::INFINITY, -1e300] {
            assert_eq!(warp(&input, 500, Quality::Rhythmic, |_| bad).frames(), 500);
        }
        assert_eq!(warp(&AudioBuffer::default(), 500, Quality::Rhythmic, |at| at).frames(), 0);
    }

    #[test]
    fn a_pitch_shift_keeps_the_length_and_moves_the_pitch() {
        let input = sine(440.0, 8000);
        for (semitones, want) in [(12.0, 880.0), (-12.0, 220.0), (7.0, 440.0 * 1.4983)] {
            let out = super::pitch(&input, semitones, Quality::Tonal);
            assert_eq!((out.sample_rate, out.channels.len(), out.frames()), (RATE, 2, 8000), "{semitones}");
            assert!((pitch(&out) / want - 1.0).abs() < 0.02, "{semitones} st plays {} Hz", pitch(&out));
            assert!(out.peak() < 0.8);
        }
        assert_eq!(super::pitch(&input, 0.0, Quality::Tonal), input);
        assert_eq!(super::pitch(&input, f32::NAN, Quality::Rhythmic), input);
        assert_eq!(super::pitch(&AudioBuffer::default(), 5.0, Quality::Tonal), AudioBuffer::default());
    }

    #[test]
    fn a_ratio_of_one_changes_nothing() {
        let input = sine(313.0, 3000);
        let out = stretch(&input, 1.0, Quality::Tonal);
        assert_eq!(out.frames(), 3000);
        for (a, b) in out.channels.iter().flatten().zip(input.channels.iter().flatten()) {
            assert!((a - b).abs() < 1e-5, "{a} != {b}");
        }
    }

    #[test]
    fn broken_buffers_and_absurd_ratios_are_survived() {
        let ragged = AudioBuffer { sample_rate: 0, channels: vec![vec![0.5; 300], vec![f32::NAN; 7], Vec::new()] };
        for input in [
            AudioBuffer::default(),
            AudioBuffer { sample_rate: RATE, channels: vec![Vec::new()] },
            AudioBuffer { sample_rate: RATE, channels: vec![vec![1.0]] },
            ragged,
        ] {
            for ratio in [0.0, -3.0, 1e-9, 1.0, 1e9, f64::NAN, f64::INFINITY] {
                let out = stretch(&input, ratio, Quality::Tonal);
                assert_eq!(stretch(&input, ratio, Quality::Rhythmic).frames(), out.frames());
                assert_eq!(out.channels.len(), input.channels.len());
                assert!(out.frames() <= input.frames() * MAX_RATIO as usize, "ratio {ratio}");
            }
        }
        assert_eq!(stretch(&sine(440.0, 1600), 1e9, Quality::Rhythmic).frames(), 1600 * MAX_RATIO as usize);
        assert_eq!(stretch(&sine(440.0, 1600), 0.0, Quality::Rhythmic).frames(), 1600 / MAX_RATIO as usize);
    }
}
