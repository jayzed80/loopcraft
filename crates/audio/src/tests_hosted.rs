//! Installed plugins in the render, played through a loader of stand-ins: an instrument that
//! holds each note's velocity as a level from the frame it starts to the frame it ends, and an
//! effect that halves what it is handed.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use hosted::{Loader, Plugin as Hosted, Touch, Transport};
use loopcraft_project::{EffectSlot, Hosted as Entry, Note as Placed, Plugin};

/// The stand-in instrument: the keys it holds, each with its level.
struct Held(Vec<(i32, f32)>);

/// One pulse per note-on, adding simultaneous starts so duplicates are audible.
struct Pulse;

impl Hosted for Pulse {
    fn process(&mut self, notes: &[Note], _transport: &Transport, l: &mut [f32], _r: &mut [f32]) {
        for n in notes.iter().filter(|n| n.touch == Touch::Key && n.vel > 0.0) {
            l[n.at as usize] += 0.25;
        }
    }
}

impl Hosted for Held {
    fn process(&mut self, notes: &[Note], _transport: &Transport, l: &mut [f32], r: &mut [f32]) {
        let mut next = notes.iter().peekable();
        for (i, (l, r)) in l.iter_mut().zip(r.iter_mut()).enumerate() {
            while let Some(n) = next.next_if(|n| n.at as usize <= i) {
                self.0.retain(|(id, _)| *id != n.note_id);
                if n.vel > 0.0 {
                    self.0.push((n.note_id, n.vel));
                }
            }
            let level: f32 = self.0.iter().map(|(_, v)| v * 0.5).sum();
            (*l, *r) = (level, level);
        }
    }

    fn save(&mut self) -> Option<Vec<u8>> {
        Some(vec![self.0.len() as u8])
    }
}

struct Half;

impl Hosted for Half {
    fn process(&mut self, notes: &[Note], _transport: &Transport, l: &mut [f32], r: &mut [f32]) {
        assert!(notes.is_empty(), "an effect is handed no notes");
        l.iter_mut().chain(r.iter_mut()).for_each(|x| *x *= 0.5);
    }
}

/// The stand-in effect that is late: it holds the sound back by `LATE` frames, and says so.
struct Late(std::collections::VecDeque<(f32, f32)>);

const LATE: usize = 100;

impl Hosted for Late {
    fn process(&mut self, _notes: &[Note], _transport: &Transport, l: &mut [f32], r: &mut [f32]) {
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            self.0.push_back((*l, *r));
            (*l, *r) = self.0.pop_front().unwrap_or_default();
        }
    }

    fn latency(&self) -> usize {
        LATE
    }
}

/// The stand-in that keeps what it is handed, in [`TOUCHED`].
struct Touched;

static TOUCHED: Mutex<Vec<Note>> = Mutex::new(Vec::new());

impl Hosted for Touched {
    fn process(&mut self, notes: &[Note], _transport: &Transport, _l: &mut [f32], _r: &mut [f32]) {
        TOUCHED.lock().unwrap().extend_from_slice(notes);
    }
}

/// The stand-in whose state is read as an installed plugin's is, off its lock ([`Hosted::saver`]):
/// the read waits in [`SAVING`] (1 while it does) until the test lets it go (2).
struct Saving;

static SAVING: (Mutex<u8>, std::sync::Condvar) = (Mutex::new(0), std::sync::Condvar::new());

impl Hosted for Saving {
    fn process(&mut self, _notes: &[Note], _transport: &Transport, _l: &mut [f32], _r: &mut [f32]) {}

    fn saver(&self) -> Option<hosted::Saver> {
        Some(Box::new(|| {
            let (state, changed) = &SAVING;
            let mut state = state.lock().unwrap();
            *state = 1;
            changed.notify_all();
            let state = changed.wait_while(state, |state| *state != 2).unwrap();
            Some(vec![*state])
        }))
    }
}

/// The stand-in that is as late as its rate is in thousands of frames a second.
struct Rated(f32);

impl Hosted for Rated {
    fn process(&mut self, _notes: &[Note], _transport: &Transport, _l: &mut [f32], _r: &mut [f32]) {}

    fn latency(&self) -> usize {
        (self.0 / 1000.0) as usize
    }
}

/// The stand-in that keeps where the song was at each block it is handed, by its uid, in
/// [`CLOCKED`], with the sample rate it was loaded at (what a VST3 plugin is told with it).
struct Clock(u64, f32);

static CLOCKED: Mutex<Vec<(u64, usize, f32, Transport)>> = Mutex::new(Vec::new());

impl Hosted for Clock {
    fn process(&mut self, _notes: &[Note], transport: &Transport, l: &mut [f32], _r: &mut [f32]) {
        CLOCKED.lock().unwrap().push((self.0, l.len(), self.1, *transport));
    }
}

/// What the stand-in [`Clock`] with `uid` was handed, each block's length and transport, and forgets it.
fn clocked(uid: u64) -> Vec<(usize, Transport)> {
    clocked_at(uid).into_iter().map(|(frames, _, t)| (frames, t)).collect()
}

/// [`clocked`], with the rate the copy handed each block was loaded at.
fn clocked_at(uid: u64) -> Vec<(usize, f32, Transport)> {
    let mut all = CLOCKED.lock().unwrap();
    let (ours, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(u, ..)| *u == uid);
    *all = rest;
    ours.into_iter().map(|(_, frames, rate, t)| (frames, rate, t)).collect()
}

/// The stand-in that keeps the parameter changes it is handed, by its uid, in [`TURNED`]: it has
/// three parameters, 4 to 6.
struct Knobs(u64);

static TURNED: Mutex<Vec<(u64, Vec<hosted::Change>)>> = Mutex::new(Vec::new());

/// What the stand-in [`Knobs`] with `uid` was handed, call by call, and forgets it (the other
/// tests' stand-ins are left alone).
fn turned(uid: u64) -> Vec<Vec<hosted::Change>> {
    let mut all = TURNED.lock().unwrap();
    let (ours, rest): (Vec<_>, Vec<_>) = all.drain(..).partition(|(u, _)| *u == uid);
    *all = rest;
    ours.into_iter().map(|(_, changes)| changes).collect()
}

impl Hosted for Knobs {
    fn process(&mut self, _notes: &[Note], _transport: &Transport, _l: &mut [f32], _r: &mut [f32]) {}

    fn params(&self) -> Vec<hosted::Param> {
        let knob =
            |id: u32| hosted::Param { id, name: format!("Knob {id}"), min: 0.0, max: 1.0, default: 0.5, normal_default: 0.5, steps: 0, automatable: true };
        (4..7).map(knob).collect()
    }

    fn automate(&mut self, changes: &[hosted::Change]) {
        TURNED.lock().unwrap().push((self.0, changes.to_vec()));
    }
}

/// The loads of the plugin with uid [`COUNTED`], which only the test that counts them uses: the
/// other tests load theirs at the same time.
static LOADS: AtomicUsize = AtomicUsize::new(0);
const COUNTED: u64 = 77;

struct Stand;

impl Loader for Stand {
    fn load(&self, entry: &Entry, _state: &[u8], rate: f32, max_block: usize) -> Result<Box<dyn Hosted>, String> {
        assert_eq!(max_block, hosted::MAX_BLOCK);
        if entry.uid == COUNTED {
            LOADS.fetch_add(1, Ordering::SeqCst);
        }
        match entry.id.as_str() {
            "held" => Ok(Box::new(Held(Vec::new()))),
            "pulse" => Ok(Box::new(Pulse)),
            "half" => Ok(Box::new(Half)),
            "touched" => Ok(Box::new(Touched)),
            "clock" => Ok(Box::new(Clock(entry.uid, rate))),
            "saving" => Ok(Box::new(Saving)),
            "cued" => Ok(Box::new(Cued)),
            "rated" => Ok(Box::new(Rated(rate))),
            "knobs" => Ok(Box::new(Knobs(entry.uid))),
            "late" => Ok(Box::new(Late(std::iter::repeat_n((0.0, 0.0), LATE).collect()))),
            _ => Err(format!("no plugin {}", entry.id)),
        }
    }
}

fn entry(id: &str, uid: u64) -> Entry {
    Entry { path: "stand.clap".into(), id: id.into(), name: id.into(), uid, ..Entry::default() }
}

/// A project at 120 BPM whose one channel is the stand-in instrument, centred, at full level.
fn project() -> Project {
    hosted::set_loader(Box::new(Stand));
    let mut p = Project { tempo: 120.0, ..Project::default() };
    p.channels[0].plugin = Plugin::of_hosted(entry("held", 1), true);
    p.channels[0].volume = 1.0;
    p
}

#[test]
fn a_hosted_instrument_starts_and_ends_each_note_at_its_frame() {
    let mut p = project();
    let id = p.channels[0].id;
    // A step at 120 BPM is an eighth of a second: the note sounds from 0.25 s to 0.375 s.
    p.patterns[0].notes.insert(id, vec![Placed { start: 2 * STEP, len: STEP, vel: 1.0, ..Placed::default() }]);
    let out = render_offline(Arc::new(p), Arc::new(SampleBank::new()), 8000, PlayMode::Pattern(0), 0.0);
    let left = &out.channels[0];
    let master = 0.5;
    assert_eq!(left[1999], 0.0, "silent before the note");
    assert!((left[2000] - master).abs() < 1e-4, "on from its first frame: {}", left[2000]);
    assert!((left[2999] - master).abs() < 1e-4);
    assert_eq!(left[3000], 0.0, "off from the frame it ends");
}

#[test]
fn a_hosted_note_delayed_into_the_tail_survives_the_silent_blocks_before_it() {
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("pulse", 145), true);
    assert!(p.channels[0].settings.set("offset", 100.0));
    p.patterns[0].notes.insert(p.channels[0].id, vec![Placed { start: 383, len: 1, vel: 1.0, ..Placed::default() }]);
    p.clips.push(Clip { track: 0, start: 0, len: 384, offset: 0, source: ClipSource::Pattern { index: 0 }, muted: false, group: 0, audio: Default::default() });
    let p = Arc::new(p);
    let bank = Arc::new(SampleBank::new());
    for out in [render_offline(p.clone(), bank.clone(), 48000, PlayMode::Song, 0.25), render_span(p, bank, 48000, PlayMode::Song, Some((0, 384)), 0.25).0] {
        // The last tick is 250 frames before the bar line. Shift adds 4800.
        let hits = out.channels[0].iter().enumerate().filter(|(_, s)| s.abs() > 1e-4).collect::<Vec<_>>();
        assert_eq!(hits.len(), 1);
        let (frame, level) = hits[0];
        assert!(frame.abs_diff(96000 + 4550) <= 1, "note-on at {frame}");
        assert!((*level - 0.25).abs() < 1e-4, "one note-on, even at the same frame");
    }
}

#[test]
fn touches_played_live_reach_a_hosted_instrument_once_and_before_the_notes_they_shape() {
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("touched", 5), true);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    let mut out = vec![0.0; 2 * 256];
    r.note_on(0, 60, 1.0);
    r.bend(0, 0.5);
    r.press(0, Some(60), 0.25);
    r.press(0, None, 2.0);
    r.press(1, None, 1.0);
    r.render(&mut out);
    let got = std::mem::take(&mut *TOUCHED.lock().unwrap());
    let touches = |touch| got.iter().filter(|n| n.touch == touch).map(|n| (n.key, n.vel)).collect::<Vec<_>>();
    assert_eq!(touches(Touch::Bend), [(0, 0.5)]);
    assert_eq!(touches(Touch::Pressure), [(60, 0.25)]);
    assert_eq!(touches(Touch::ChannelPressure), [(0, 1.0)], "held to 0–1; another channel's is not handed over");
    assert_eq!(got.last().map(|n| (n.touch, n.key, n.vel)), Some((Touch::Key, 60, 1.0)), "the note starts after its touches");
    r.render(&mut out);
    assert!(TOUCHED.lock().unwrap().is_empty(), "a touch is handed over once");
}

#[test]
fn hosted_plugins_are_told_the_tempo_the_signature_and_where_the_song_is() {
    use loopcraft_project::{Clip, Marker};
    // A song of four bars at 90 BPM, two of 4/4 then two of 3/4; a clock for an instrument and
    // one for an effect on the master.
    let mut p = Project { tempo: 90.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 60), true);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("clock", 61), false), ..EffectSlot::default() });
    let pattern = ClipSource::Pattern { index: 0 };
    p.clips.push(Clip { track: 0, start: 0, len: 2 * 4 * PPQ + 2 * 3 * PPQ, offset: 0, source: pattern, muted: false, group: 0, audio: Default::default() });
    p.markers = vec![Marker::signature(8 * PPQ, 3, 4)];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    let mut out = vec![0.0; 2 * 256];
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;

    // Stopped: at the start, standing still, at the song's tempo.
    r.render(&mut out);
    let stopped = clocked(60);
    assert_eq!(stopped, [(256, Transport { tempo: 90.0, ..Transport::default() })]);
    assert_eq!(clocked(61), stopped, "an effect is told the same");

    // Playing: each block where it starts, a quarter note every 2/3 s.
    r.play();
    r.render(&mut out);
    r.render(&mut out);
    let played = clocked(60);
    let [(_, first), (_, second)] = played[..] else { panic!("two blocks: {played:?}") };
    assert_eq!(first, Transport { playing: true, tempo: 90.0, ..Transport::default() });
    assert!(second.playing && near(second.quarters, 256.0 / 8000.0 * 1.5) && near(second.seconds, 256.0 / 8000.0), "{second:?}");
    assert_eq!((second.bar, second.bar_start, second.beats, second.unit), (0, 0.0, 4, 4));
    assert_eq!(clocked(61), played);

    // A beat into the second bar of 3/4: its start, its number and its signature.
    r.seek(f64::from(8 * 4 * PPQ / 4 + 3 * PPQ + PPQ));
    r.render(&mut out);
    let [(_, there)] = clocked(60)[..] else { panic!("one block") };
    assert!(near(there.quarters, 12.0) && near(there.seconds, 8.0), "{there:?}");
    assert_eq!((there.bar, there.bar_start, there.beats, there.unit), (3, 11.0, 3, 4));
    assert!(near(clocked(61)[0].1.quarters, 12.0));

    // A block longer than a plugin is told to expect is handed over in parts, each where it starts.
    r.seek(0.0);
    let mut long = vec![0.0; 2 * (hosted::MAX_BLOCK + 100)];
    r.render(&mut long);
    for uid in [60, 61] {
        let parts = clocked(uid);
        assert_eq!(parts.iter().map(|(frames, _)| *frames).collect::<Vec<_>>(), [hosted::MAX_BLOCK, 100]);
        assert!(near(parts[0].1.quarters, 0.0) && near(parts[1].1.quarters, hosted::MAX_BLOCK as f64 / 8000.0 * 1.5), "{parts:?}");
    }

    // Counting in, the song is not playing yet.
    r.stop();
    r.lead_in = LeadIn::Count;
    r.play();
    r.render(&mut out);
    assert!(clocked(60).iter().all(|(_, t)| !t.playing && t.quarters == 0.0));
    let _ = clocked(61);
}

#[test]
fn the_time_a_hosted_plugin_is_told_runs_on_through_a_tempo_change() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    // 120 BPM for two bars, then a tempo clip holds 60 BPM for two more.
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 62), true);
    let sixty = (60.0 - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, sixty)], ..AutomationClip::default() });
    for (track, (start, source)) in [(0, ClipSource::Pattern { index: 0 }), (8 * PPQ, ClipSource::Automation { index: 0 })].into_iter().enumerate() {
        p.clips.push(Clip { track, start, len: 16 * PPQ - start, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.play();
    let mut out = vec![0.0; 2 * 256];
    // Six seconds: four at 120 BPM, then two at 60.
    for _ in 0..(6 * 8000 / 256) {
        r.render(&mut out);
    }
    // The time told is the time played: each block 256 frames on from the one before, to the sample.
    let told = clocked(62);
    for (n, (_, t)) in told.iter().enumerate() {
        assert!((t.seconds - (n * 256) as f64 / 8000.0).abs() < 1e-9, "block {n}: {t:?}");
        assert_eq!(t.samples, (n * 256) as i64, "block {n} in samples");
    }
    let last = told.last().map(|(_, t)| *t).unwrap_or_default();
    assert!(last.quarters > 9.5 && (last.tempo - 60.0).abs() < 0.01, "past the change: {last:?}");
}

#[test]
fn a_hosted_plugin_is_told_the_loop_region_playback_goes_round() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    // 120 BPM for two bars, then 60: a loop over the third bar starts 4 s in and ends 8 s in.
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 90), true);
    let sixty = (60.0 - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, sixty)], ..AutomationClip::default() });
    for (track, (start, source)) in [(0, ClipSource::Pattern { index: 0 }), (8 * PPQ, ClipSource::Automation { index: 0 })].into_iter().enumerate() {
        p.clips.push(Clip { track, start, len: 16 * PPQ - start, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.set_loop(Some((8 * PPQ, 12 * PPQ)));
    let mut out = vec![0.0; 2 * 256];
    let mut told = |r: &mut Renderer| {
        r.render(&mut out);
        clocked(90).into_iter().map(|(_, t)| t.cycle).collect::<Vec<_>>()
    };
    // Standing still and playing alike, each block is told the region.
    let still = told(&mut r);
    let [Some(cycle)] = still[..] else { panic!("one block, told a loop: {still:?}") };
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    assert!(near(cycle.start, 8.0) && near(cycle.end, 12.0) && near(cycle.start_seconds, 4.0) && near(cycle.end_seconds, 8.0), "{cycle:?}");
    r.play();
    let played = told(&mut r);
    assert!(!played.is_empty() && played.iter().all(|c| *c == Some(cycle)), "{played:?}");
    // With looping off, a pattern played or no region set, playback goes round none: none is told.
    r.looping = false;
    let unlooped = told(&mut r);
    r.looping = true;
    r.mode = PlayMode::Pattern(0);
    let pattern = told(&mut r);
    r.mode = PlayMode::Song;
    r.set_loop(None);
    let unset = told(&mut r);
    for (what, cycles) in [("looping off", unlooped), ("a pattern", pattern), ("no region", unset)] {
        assert!(!cycles.is_empty() && cycles.iter().all(Option::is_none), "{what}: {cycles:?}");
    }
}

#[test]
fn at_half_speed_a_hosted_plugin_is_told_the_slowed_clock_and_tempo_and_loop() {
    // Beats 4 to 8 at 120 BPM played at half speed (60 BPM): 4 s to 8 s on the playhead's clock.
    let mut r = clocked_song(91, 8000.0);
    r.half_speed = true;
    r.set_loop(Some((4 * PPQ, 8 * PPQ)));
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for _ in 0..(10 * 8000 / 256) {
        r.render(&mut out);
    }
    let told = clocked(91);
    let near = |a: f64, b: f64| (a - b).abs() < 1e-3;
    assert!(told.iter().all(|(_, t)| t.tempo == 60.0 && t.cycle.is_some_and(|c| near(c.start_seconds, 4.0) && near(c.end_seconds, 8.0))), "{:?}", told.last());
    // The first block after the wrap is where the loop says it starts, on the same clock.
    let wrapped = told.windows(2).find(|w| w[1].1.quarters < w[0].1.quarters).map(|w| w[1].1);
    assert!(wrapped.is_some_and(|t| near(t.quarters, 4.0) && near(t.seconds, 4.0)), "{wrapped:?}");

    // Half speed turned on and off while playing: the clock follows from where the song is, on
    // the same footing as the loop, both ways.
    let mut r = clocked_song(93, 8000.0);
    r.set_loop(Some((4 * PPQ, 8 * PPQ)));
    r.play();
    for half in [false, true, false, true] {
        r.set_half_speed(half);
        for _ in 0..(3 * 8000 / 256) {
            r.render(&mut out);
        }
    }
    let told = clocked(93);
    assert!(told.iter().any(|(_, t)| t.tempo == 60.0) && told.iter().any(|(_, t)| t.tempo == 120.0));
    for (_, t) in &told {
        let beat = 60.0 / t.tempo;
        let Some(cycle) = t.cycle else { panic!("a loop is told: {t:?}") };
        assert!(near(t.seconds, t.quarters * beat) && near(cycle.start_seconds, 4.0 * beat) && near(cycle.end_seconds, 8.0 * beat), "{t:?}");
    }

    // The slowest tempo a project has, halved, is told as it is played.
    let mut p = Project { tempo: 10.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 92), true);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.half_speed = true;
    r.play();
    r.render(&mut out);
    let slowest = clocked(92);
    assert!(!slowest.is_empty() && slowest.iter().all(|(_, t)| t.tempo == 5.0), "{slowest:?}");
}

#[test]
fn a_hosted_plugin_is_told_every_frame_played_from_a_seek_half_way_between_two() {
    // Tick 12 at 128 BPM is 2812.5 frames in at 48 kHz: rounded once, then 256 frames a block.
    let mut p = Project { tempo: 128.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 67), true);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 48000.0);
    r.seek(12.0);
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for block in 0..4 {
        // Half way, the device is opened again at the rate it had (another buffer size, say).
        if block == 2 {
            let staged = r.basis().retune(48000.0);
            drop(r.install(staged));
        }
        r.render(&mut out);
    }
    let samples: Vec<i64> = clocked(67).iter().map(|(_, t)| t.samples).collect();
    assert_eq!(samples, [2813, 3069, 3325, 3581], "each block exactly the 256 frames played after the one before");
}

/// A song of four bars at 120 BPM whose one channel is the stand-in [`Clock`] with `uid`.
fn clocked_song(uid: u64, rate: f32) -> Renderer {
    use loopcraft_project::Clip;
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", uid), true);
    let source = ClipSource::Pattern { index: 0 };
    p.clips.push(Clip { track: 0, start: 0, len: 16 * PPQ, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), rate);
    r.mode = PlayMode::Song;
    r
}

#[test]
fn a_hosted_plugin_is_told_the_frames_at_the_new_rate_when_the_rate_changes_while_playing() {
    let mut r = clocked_song(68, 44100.0);
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for _ in 0..100 {
        r.render(&mut out);
    }
    drop(clocked(68));
    // The output device opens again at 48 kHz, as the desktop app does it: staged, then installed
    // before its first block. The plugin is loaded again at 48 kHz with it.
    let staged = r.basis().retune(48000.0);
    drop(r.install(staged));
    assert_eq!(r.hosts().rate(), 48000.0);
    for _ in 0..2 {
        r.render(&mut out);
    }
    // A copy that still runs at another rate (handed over late, made for the rate before) is told
    // the time in its own frames.
    drop(r.set_hosts(Arc::new(Hosts::build(&r.project, 44100.0, &r.hosts()))));
    r.render(&mut out);
    // 25600 frames at 44.1 kHz are 27863.9 at 48 kHz: the time goes on, now counted at 48 kHz.
    let told: Vec<(f32, f64, i64)> = clocked_at(68).iter().map(|(_, rate, t)| (*rate, t.seconds, t.samples)).collect();
    let counted: Vec<(f32, i64)> = told.iter().map(|(rate, _, samples)| (*rate, *samples)).collect();
    assert_eq!(counted, [(48000.0, 27864), (48000.0, 28120), (44100.0, 26070)], "{told:?}");
    for (n, (_, seconds, _)) in told.iter().enumerate() {
        assert!((seconds - (25600.0 / 44100.0 + (n * 256) as f64 / 48000.0)).abs() < 1e-9, "block {n}: {seconds}");
    }
}

#[test]
fn notes_held_across_a_change_of_rate_go_on_on_the_new_copy_and_end_where_they_would_have() {
    // A note of the pattern half a second long (a quarter at 120 BPM), and a key held down live.
    let mut p = project();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: PPQ, vel: 1.0, ..Placed::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 44100.0);
    r.play();
    let mut out = vec![0.0; 2 * 100];
    for _ in 0..100 {
        r.render(&mut out);
    }
    r.note_on(0, 72, 0.5);
    r.render(&mut out);
    assert!((out[0] - 0.75).abs() < 1e-4, "both sound: {}", out[0]);
    // The output goes to 48 kHz with 10 100 of the note's 22 050 frames played: 11 950 left, which
    // are 13 006.8 at 48 kHz. The instrument is loaded again for it.
    let staged = r.basis().retune(48000.0);
    drop(r.install(staged));
    let mut left: Vec<f32> = Vec::new();
    for block in 0..150 {
        if block == 140 {
            r.note_off(0, 72);
        }
        r.render(&mut out);
        left.extend(out.iter().step_by(2));
    }
    assert!((left[0] - 0.75).abs() < 1e-4, "both go on on the new copy: {}", left[0]);
    let ends = left.iter().position(|x| (x - 0.75).abs() > 1e-4).unwrap_or(left.len());
    assert!((13_005..=13_007).contains(&ends), "the pattern's note ends {ends} frames on");
    assert!(left[ends..14_000].iter().all(|x| (x - 0.25).abs() < 1e-4), "the key held down holds on");
    assert!(left[14_000..].iter().all(|x| *x == 0.0), "and ends when it is let go");
}

#[test]
fn a_plugins_state_is_read_for_a_change_of_rate_without_holding_it() {
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("saving", 74), true);
    let old = Arc::new(Hosts::build(&p, 44100.0, &Hosts::default()));
    let shared = old.get(74).cloned().unwrap();
    // The copies are loaded again at 48 kHz on a worker, which reads the old copy's state first...
    let worker = {
        let (p, old) = (p.clone(), old.clone());
        std::thread::spawn(move || Hosts::build(&p, 48000.0, &old))
    };
    let (state, changed) = &SAVING;
    drop(changed.wait_while(state.lock().unwrap(), |state| *state != 1).unwrap());
    // ...while the project is saved: the copy is free for it.
    assert!(shared.try_lock().is_ok(), "the copy is not held while its state is read");
    let mut saved = p.clone();
    old.store(&mut saved);
    *state.lock().unwrap() = 2;
    changed.notify_all();
    assert!(worker.join().unwrap().get(74).is_some());
}

/// A project whose master holds an effect as late as its rate in kHz, at `uid`.
fn rated(uid: u64) -> Project {
    let mut p = project();
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("rated", uid), false), ..EffectSlot::default() });
    p
}

#[test]
fn a_device_open_that_was_given_up_leaves_the_delays_of_the_plugins_that_play() {
    let p = rated(75);
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 44100.0);
    assert_eq!(r.latency(), 44);
    // The output device was to open at 48 kHz, its plugins loaded for it, and then did not...
    drop(r.basis().retune(48000.0));
    // ...so an edit planned after it plans with the delays of the copies that still play.
    r.set_project(Arc::new(Project { tempo: 130.0, ..p }));
    assert_eq!((r.latency(), r.hosts().delay(75)), (44, 44));
}

#[test]
fn copies_made_for_another_rate_and_never_taken_over_leave_the_delays_alone() {
    let p = rated(78);
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 48000.0);
    // A worker loaded the plugins for the rate before the device changed it, and gave them up.
    let stale = Hosts::build(&p, 44100.0, &r.hosts());
    assert_eq!(stale.delay(78), 44);
    r.set_project(Arc::new(Project { tempo: 130.0, ..p.clone() }));
    assert_eq!(r.latency(), 48);
    drop(stale);
    // Copies that are taken over bring their delays with them.
    let staged = r.basis().stage_hosted(Arc::new(p.clone()), Arc::new(Hosts::build(&p, 48000.0, &Hosts::default())));
    drop(r.install(staged));
    assert_eq!((r.latency(), r.hosts().delay(78)), (48, 48));
}

#[test]
fn an_edit_staged_before_a_plugin_finished_loading_is_staged_again_with_its_delay() {
    // An effect was added and is still loading: until it is, it is not late at all.
    let enabled = Arc::new(rated(79));
    let mut r = Renderer::new(Arc::new(project()), Arc::new(SampleBank::new()), 48000.0);
    r.set_project(enabled.clone());
    assert_eq!(r.latency(), 0);
    // It is turned off, staged with the copies loaded so far...
    let mut off = (*enabled).clone();
    off.mixer[0].effects[0].enabled = false;
    let off = Arc::new(off);
    let staged = r.basis().stage(off.clone());
    // ...while it finishes loading, and the delay it reports is planned for the mix.
    let loaded = Arc::new(Hosts::build(&enabled, 48000.0, &r.hosts()));
    let worker = r.basis().stage_hosted(enabled, loaded);
    drop(r.install(worker));
    assert_eq!(r.latency(), 48);
    // What was staged before it came is not what the renderer has now: it is staged again, and
    // the effect that is off delays nothing. Its copy fits the project, so nothing else would.
    assert!(!r.current(&staged));
    drop(staged);
    let staged = r.basis().stage(off.clone());
    assert!(r.current(&staged));
    drop(r.install(staged));
    assert_eq!(r.latency(), 0);
    assert!(r.hosts().fits(&off, 48000.0));
}

#[test]
fn a_pause_keeps_the_time_a_hosted_plugin_is_told_and_a_seek_reads_it_anew() {
    // Quarter 8 at 120 BPM is four seconds in; the tempo then drops to 60, which would put it at eight.
    let mut r = clocked_song(69, 8000.0);
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for _ in 0..125 {
        r.render(&mut out);
    }
    r.set_project(Arc::new(Project { tempo: 60.0, ..(*r.project).clone() }));
    r.pause();
    r.render(&mut out);
    r.render(&mut out);
    r.play();
    r.render(&mut out);
    let told: Vec<Transport> = clocked(69).into_iter().skip(125).map(|(_, t)| t).collect();
    let still = |t: &Transport| (t.playing, (t.seconds * 1e6).round() / 1e6, t.samples);
    assert_eq!(told.iter().map(still).collect::<Vec<_>>(), [(false, 4.0, 32000), (false, 4.0, 32000), (true, 4.0, 32000)]);
    r.render(&mut out);
    let on = clocked(69).iter().map(|(_, t)| still(t)).collect::<Vec<_>>();
    assert_eq!(on, [(true, 4.032, 32256)], "playing on from where it paused");
    // Put back where it stands, the playhead is told the time of the tempo it plays at now.
    r.pause();
    let at = r.pos;
    r.seek(at);
    r.render(&mut out);
    let read = clocked(69).first().map(|(_, t)| *t).unwrap_or_default();
    assert!((read.seconds - at / f64::from(PPQ)).abs() < 1e-9, "a quarter a second at 60 BPM: {read:?}");
}

#[test]
fn a_pause_marker_keeps_the_time_a_hosted_plugin_is_told() {
    // A pause marker at tick 770, which falls between two frames, just past quarter 8 (four
    // seconds in at 120 BPM); the tempo drops to 60 on the way, which would put it at eight.
    let mut r = clocked_song(70, 8000.0);
    let pause = loopcraft_project::Marker { tick: 770, kind: MarkerKind::Pause, ..Default::default() };
    r.set_project(Arc::new(Project { markers: vec![pause], ..(*r.project).clone() }));
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for _ in 0..125 {
        r.render(&mut out);
    }
    r.set_project(Arc::new(Project { tempo: 60.0, ..(*r.project).clone() }));
    // Two ticks at 60 BPM are 166.7 frames: 167 are played, the playhead is put back on the
    // marker, and the rest of the block stands there, a block of its own.
    r.render(&mut out);
    assert!(!r.playing && r.pos == 770.0, "paused on the marker at {}", r.pos);
    r.render(&mut out);
    r.play();
    r.render(&mut out);
    r.render(&mut out);
    let told: Vec<_> = clocked(70).into_iter().skip(125).map(|(frames, t)| (frames, t.playing, (t.seconds * 1e6).round() / 1e6, t.samples)).collect();
    let paused = (false, 4.020875, 32167);
    assert_eq!(
        told,
        [
            (167, true, 4.0, 32000),
            (89, paused.0, paused.1, paused.2),
            (256, paused.0, paused.1, paused.2),
            (256, true, 4.020875, 32167),
            (256, true, 4.052875, 32423)
        ]
    );
}

#[test]
fn a_hosted_plugin_is_told_the_tempo_where_a_loop_wraps_to() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    // A 60 BPM tempo clip from quarter 4 on, the loop the first eight quarters: the stored 120 BPM
    // plays where the loop starts.
    let mut r = clocked_song(71, 8000.0);
    let mut p = (*r.project).clone();
    let sixty = (60.0 - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, sixty)], ..AutomationClip::default() });
    let source = ClipSource::Automation { index: 0 };
    p.clips.push(Clip { track: 1, start: 4 * PPQ, len: 8 * PPQ, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    r.set_project(Arc::new(p));
    r.set_loop(Some((0, 8 * PPQ)));
    // The block starts at the loop's end, under the 60 BPM clip, and wraps at once.
    r.seek(f64::from(8 * PPQ));
    r.play();
    let mut out = vec![0.0; 2 * 256];
    r.render(&mut out);
    // And it plays at it: 256 frames at 120 BPM and 8 kHz are 6.144 ticks, where the next block starts.
    assert!((r.pos - 6.144).abs() < 1e-9, "played on at 120 BPM to {}", r.pos);
    r.render(&mut out);
    let told: Vec<(f64, f64, f64)> = clocked(71).iter().map(|(_, t)| (t.quarters * f64::from(PPQ), t.tempo, t.seconds)).collect();
    let near = |(a, b, c): (f64, f64, f64), (x, y, z): (f64, f64, f64)| (a - x).abs() < 1e-9 && (b - y).abs() < 1e-9 && (c - z).abs() < 1e-9;
    assert!(near(told[0], (0.0, 120.0, 0.0)) && near(told[1], (6.144, 120.0, 0.032)), "the loop's start, its tempo, then on at it: {told:?}");
}

/// [`clocked_song`] with a 60 BPM tempo clip over quarters `from..to`; the stored tempo is 120.
fn clocked_song_at_sixty(uid: u64, (from, to): (u32, u32)) -> Renderer {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    let mut r = clocked_song(uid, 8000.0);
    let mut p = (*r.project).clone();
    let sixty = (60.0 - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, sixty)], ..AutomationClip::default() });
    let source = ClipSource::Automation { index: 0 };
    p.clips.push(Clip { track: 1, start: from * PPQ, len: (to - from) * PPQ, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    r.set_project(Arc::new(p));
    r
}

/// 120 BPM at 8 kHz: ticks a frame.
const AT_120: f64 = 120.0 * 96.0 / (60.0 * 8000.0);

#[test]
fn a_loop_that_wraps_inside_a_block_plays_on_at_the_tempo_where_it_starts() {
    // The loop is the first eight quarters; the last four are under a 60 BPM clip, the first play
    // at the stored 120. A block starts 100 frames or so before the loop's end.
    let mut r = clocked_song_at_sixty(72, (4, 12));
    r.set_loop(Some((0, 8 * PPQ)));
    r.seek(f64::from(8 * PPQ) - 1.2);
    r.play();
    let mut out = vec![0.0; 2 * 256];
    r.render(&mut out);
    // The plugin is handed the block up to the wrap at 60 BPM, then one from the loop's start at 120.
    let told = clocked(72);
    let [(before, up), (after, round)] = told.as_slice() else { panic!("two blocks: {told:?}") };
    assert!(before + after == 256 && up.tempo == 60.0 && up.quarters < 8.0, "{told:?}");
    assert!((round.quarters, round.tempo, round.seconds) == (0.0, 120.0, 0.0), "{round:?}");
    // And the playhead moved on from the loop's start at 120 BPM, where the next block is told it is.
    assert!((r.pos - *after as f64 * AT_120).abs() < 1e-9, "{} after {after} frames", r.pos);
    r.render(&mut out);
    let next = clocked(72).first().map(|(_, t)| *t).unwrap_or_default();
    assert!((next.quarters * f64::from(PPQ) - *after as f64 * AT_120).abs() < 1e-9 && next.tempo == 120.0, "{next:?}");
    assert!((next.seconds - *after as f64 / 8000.0).abs() < 1e-9, "{next:?}");
}

#[test]
fn a_jump_that_waits_for_its_bar_lands_at_the_tempo_where_it_lands() {
    // Under a 60 BPM clip over the first two bars, a jump marker on beat 3 waits for the bar line
    // (quarter 4) and goes on to quarter 12, where the stored 120 BPM plays.
    let mut r = clocked_song_at_sixty(73, (0, 8));
    let jump = loopcraft_project::Marker { tick: 2 * PPQ, kind: MarkerKind::Jump, to: 12 * PPQ, ..Default::default() };
    r.set_project(Arc::new(Project { markers: vec![jump], jumps: loopcraft_project::perform::Quantize::Bar, ..(*r.project).clone() }));
    // From a tick in, so that the bar line falls inside a block (83.3 frames before 32000).
    r.seek(1.0);
    r.play();
    let mut out = vec![0.0; 2 * 256];
    // Four quarters at 60 BPM are four seconds: 32000 frames, and a little more.
    for _ in 0..130 {
        r.render(&mut out);
    }
    let told = clocked(73);
    let landed = told.iter().position(|(_, t)| t.quarters >= 12.0).unwrap_or(told.len());
    let ((before, up), (after, there)) = (told[landed - 1], told[landed]);
    assert!(up.tempo == 60.0 && (up.quarters * f64::from(PPQ) + before as f64 * 0.012 - 4.0 * f64::from(PPQ)).abs() < 0.012, "up to the bar line: {up:?}");
    // Where it lands is read off the song: eight quarters at 60 BPM, then four at 120, are 10 s.
    assert!((there.quarters, there.tempo) == (12.0, 120.0) && (there.seconds - 10.0).abs() < 1e-9, "{there:?}");
    let next = told[landed + 1].1;
    assert!((next.quarters * f64::from(PPQ) - (12.0 * f64::from(PPQ) + after as f64 * AT_120)).abs() < 1e-9 && next.tempo == 120.0, "on at 120 BPM: {next:?}");
}

#[test]
fn a_tempo_map_of_a_dense_curve_is_made_in_a_moment() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip};
    // A tempo clip of 200 000 points: read from its first point at each, its map would take
    // hours; found by halving, a moment.
    let mut p = project();
    let points = (0..200_000u32).map(|i| AutoPoint::at(i * 4, (i % 7) as f32 / 6.0)).collect();
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    let source = ClipSource::Automation { index: 0 };
    p.clips.push(Clip { track: 1, start: 0, len: 800_000, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    let started = std::time::Instant::now();
    let map = TempoMap::of(&p);
    assert!(started.elapsed().as_secs_f64() < 5.0, "took {:?}", started.elapsed());
    assert!(map.secs(&p, 800_000.0) > 0.0);
}

#[test]
fn staging_updates_the_tempo_map_when_a_longer_bar_changes_the_overlap() {
    use loopcraft_project::{AutoPoint, AutomationClip, CurveMode};
    let mut p = Project::default();
    let hold = AutoPoint { mode: CurveMode::Hold, ..AutoPoint::at(0, 0.2) };
    for (start, len, points) in [(384, 384, vec![AutoPoint::at(0, 0.5)]), (0, 408, vec![hold, AutoPoint::at(384, 0.8)])] {
        let index = p.automation.len();
        p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
        p.clips.push(Clip {
            track: index,
            start,
            len,
            offset: 0,
            source: ClipSource::Automation { index },
            muted: false,
            group: 0,
            audio: loopcraft_project::AudioProps { automation_trimmed: Some(false), automation_tail: (start == 0).then_some((384, 384)), ..Default::default() },
        });
    }
    let bank = Arc::new(SampleBank::new());
    let mut staged = Renderer::new(Arc::new(p.clone()), bank.clone(), 8000.0);
    assert_eq!(tempo_at(&p, 384.0), Target::tempo(0.5));
    p.beats_per_bar = 5;
    assert_eq!(tempo_at(&p, 384.0), Target::tempo(0.8));
    staged.set_project(Arc::new(p.clone()));
    let fresh = Renderer::new(Arc::new(p.clone()), bank, 8000.0);
    assert_eq!(staged.tempos.secs(&p, 408.0), fresh.tempos.secs(&p, 408.0));
}

#[test]
fn staging_keeps_the_tempo_map_until_the_tempo_changes() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip};
    let mut p = project();
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, 0.5), AutoPoint::at(PPQ, 0.25)], ..AutomationClip::default() });
    p.clips.push(Clip {
        track: 1,
        start: 0,
        len: PPQ,
        offset: 0,
        source: ClipSource::Automation { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000.0);
    let first = r.tempos.clone();
    // A mixer edit, or a note, leaves the tempo as it was: the map is kept, not made again.
    p.mixer[1].volume = 0.25;
    r.set_project(Arc::new(p.clone()));
    assert!(Arc::ptr_eq(&first, &r.tempos), "kept across an edit that leaves the tempo alone");
    // So is a tempo clip renamed, recoloured, starred or grouped: it bends time as it did.
    (p.automation[0].name, p.automation[0].color, p.automation[0].favorite, p.clips[0].group) = ("Ride".into(), [1, 2, 3], true, 4);
    r.set_project(Arc::new(p.clone()));
    assert!(Arc::ptr_eq(&first, &r.tempos), "kept across an edit of what the tempo clip is called and looks like");
    // The stored tempo, a tempo clip's curve, its place or a mute on its track each make it anew.
    let edits: [fn(&mut Project); 4] =
        [|p| p.tempo = 90.0, |p| p.automation[0].points[1].value = 0.75, |p| p.clips[0].start = PPQ, |p| p.tracks[1].muted = true];
    for edit in edits {
        let before = r.tempos.clone();
        let mut changed = p.clone();
        edit(&mut changed);
        r.set_project(Arc::new(changed.clone()));
        assert!(!Arc::ptr_eq(&before, &r.tempos), "made anew");
        assert_eq!(r.tempos.secs(&changed, f64::from(PPQ)), TempoMap::of(&changed).secs(&changed, f64::from(PPQ)));
        r.set_project(Arc::new(p.clone()));
    }
}

#[test]
fn the_time_a_hosted_plugin_is_told_never_runs_back_under_a_pulsing_tempo() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, CurveMode, TEMPO_RANGE};
    // A tempo that pulses between 60 and 120 BPM in two steps over 36 ticks, played from tick 17.
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 65), true);
    let bpm = |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    let pulse = AutoPoint { mode: CurveMode::Pulse, steps: 2, ..AutoPoint::at(0, bpm(60.0)) };
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![pulse, AutoPoint::at(36, bpm(120.0))], ..AutomationClip::default() });
    for (track, (len, source)) in [(4 * PPQ, ClipSource::Pattern { index: 0 }), (36, ClipSource::Automation { index: 0 })].into_iter().enumerate() {
        p.clips.push(Clip { track, start: 0, len, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let p = Arc::new(p);
    let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.seek(17.0);
    r.play();
    let mut out = vec![0.0; 2 * 128];
    for _ in 0..40 {
        r.render(&mut out);
    }
    let told = clocked(65);
    let start = told.first().map_or(f64::NAN, |(_, t)| t.seconds);
    assert!((start - TempoMap::of(&p).secs(&p, 17.0)).abs() < 1e-9, "it starts where the map has tick 17: {start}");
    let mut played = 0;
    for (frames, t) in &told {
        assert!((t.seconds - start - played as f64 / 8000.0).abs() < 1e-9, "after {played} frames: {t:?}");
        played += frames;
    }
    assert_eq!(played, 40 * 128);
    assert!(told.last().is_some_and(|(_, t)| t.quarters > 36.0 / f64::from(PPQ)), "it played through the pulse");
}

#[test]
fn a_loop_that_wraps_many_times_a_block_tells_each_part_where_it_is_in_the_loop() {
    // At 48 kHz and 522 BPM a loop of one tick wraps every 58 frames or so, well over a hundred
    // times in a long block: the block ends at each wrap, and each the plugin is handed starts
    // inside the loop.
    let mut p = Project { tempo: 522.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 66), true);
    let pattern = ClipSource::Pattern { index: 0 };
    p.clips.push(loopcraft_project::Clip { track: 0, start: 0, len: 4 * PPQ, offset: 0, source: pattern, muted: false, group: 0, audio: Default::default() });
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 48000.0);
    r.mode = PlayMode::Song;
    r.set_loop(Some((PPQ, PPQ + 1)));
    r.seek(f64::from(PPQ));
    r.play();
    let mut long = vec![0.0; 2 * (2 * hosted::MAX_BLOCK)];
    r.render(&mut long);
    let parts = clocked(66);
    assert!(parts.len() > 100, "{} blocks", parts.len());
    assert_eq!(parts.iter().map(|(frames, _)| frames).sum::<usize>(), 2 * hosted::MAX_BLOCK, "every frame, once");
    for (_, t) in parts {
        let tick = t.quarters * f64::from(PPQ);
        assert!(t.playing && (f64::from(PPQ)..f64::from(PPQ) + 1.0).contains(&tick), "inside the loop: {t:?}");
    }
}

#[test]
fn hosted_plugins_are_told_where_each_part_of_a_block_actually_starts() {
    // At 312.5 BPM and 8000 frames a second a frame is 1/16 of a tick, exactly: a loop of one
    // quarter note is six blocks of 256 frames, and the seventh starts where it wraps to.
    let mut p = Project { tempo: 312.5, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 63), true);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("clock", 64), false), ..EffectSlot::default() });
    let pattern = ClipSource::Pattern { index: 0 };
    p.clips.push(loopcraft_project::Clip { track: 0, start: 0, len: 4 * PPQ, offset: 0, source: pattern, muted: false, group: 0, audio: Default::default() });
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.set_loop(Some((0, PPQ)));
    r.play();
    let mut out = vec![0.0; 2 * 256];
    for _ in 0..7 {
        r.render(&mut out);
    }
    for uid in [63, 64] {
        let told = clocked(uid);
        assert_eq!(told.len(), 7);
        assert!((told[5].1.quarters - 5.0 / 6.0).abs() < 1e-9, "{:?}", told[5]);
        assert_eq!((told[6].1.quarters, told[6].1.seconds, told[6].1.playing), (0.0, 0.0, true), "the wrap, not the loop's end");
    }

    // A count-in of a bar (3072 frames at 625 BPM) ends inside a long block: the block ends with
    // it, and the next is told the song plays, from its start.
    r.stop();
    r.set_loop(None);
    r.set_project(Arc::new(Project { tempo: 625.0, ..(*r.project).clone() }));
    r.lead_in = LeadIn::Count;
    r.play();
    let mut long = vec![0.0; 2 * (hosted::MAX_BLOCK + 100)];
    r.render(&mut long);
    for uid in [63, 64] {
        let parts = clocked(uid);
        let [(counted, first), (played, second)] = parts[..] else { panic!("two parts: {parts:?}") };
        assert!(counted == 3072 && !first.playing && first.quarters == 0.0, "{first:?}");
        assert!(played == hosted::MAX_BLOCK + 100 - 3072 && second.playing && second.quarters == 0.0, "{second:?}");
    }
}

#[test]
fn an_export_tells_hosted_plugins_the_song_stopped_from_its_last_frame_at_the_tempo_it_ended_at() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    // A bar held at 60 BPM by a tempo clip (the project is at 120; past the bar the clip has run
    // out): four seconds. At 8 kHz that is 32000 frames, which ends 256 frames into the 32nd block
    // of 1024 an export renders in; at 8192 Hz it is 32768, which ends with the 32nd.
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 80), true);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("clock", 81), false), ..EffectSlot::default() });
    let sixty = (60.0 - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    p.automation.push(AutomationClip { target: Target::Tempo, points: vec![AutoPoint::at(0, sixty)], ..AutomationClip::default() });
    for (track, source) in [ClipSource::Pattern { index: 0 }, ClipSource::Automation { index: 0 }].into_iter().enumerate() {
        p.clips.push(Clip { track, start: 0, len: 4 * PPQ, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let p = Arc::new(p);
    let near = |a: f64, b: f64| (a - b).abs() < 1e-6;
    for (rate, song, cut) in [(8000, 32000, Some((256, 768))), (8192, 32768, None)] {
        // As an export renders it: once through, in blocks of 1024, on through two blocks of its tail.
        let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), rate as f32);
        r.mode = PlayMode::Song;
        r.looping = false;
        r.play();
        let mut out = vec![0.0; 2 * 1024];
        for _ in 0..34 {
            r.render(&mut out);
        }
        for uid in [80, 81] {
            let parts = clocked(uid);
            assert_eq!(parts.iter().map(|(frames, _)| frames).sum::<usize>(), 34 * 1024, "every frame, once at {rate}");
            let played = parts.iter().take_while(|(_, t)| t.playing).count();
            let before = parts.iter().take(played).map(|(frames, _)| frames).sum::<usize>();
            assert_eq!(before, song, "played to its end and no further at {rate}: {parts:?}");
            let (Some((last, _)), Some((first, stopped))) = (played.checked_sub(1).and_then(|n| parts.get(n)), parts.get(played)) else {
                panic!("it plays, then stops: {parts:?}");
            };
            if let Some(cut) = cut {
                assert_eq!((*last, *first), cut, "the block is cut where the song ends: {parts:?}");
            } else {
                assert_eq!((*last, *first), (1024, 1024), "it ends with a block: {parts:?}");
            }
            assert!(near(stopped.quarters, 4.0) && near(stopped.seconds, 4.0) && stopped.samples == song as i64, "where it ended: {stopped:?}");
            let tail = parts.get(played..).unwrap_or_default();
            assert!(tail.iter().filter(|(frames, _)| *frames == 1024).count() >= 2, "whole blocks of the tail: {parts:?}");
            for (_, t) in tail {
                assert!(!t.playing && (t.tempo - 60.0).abs() < 0.01, "stopped through the tail, at the tempo it ended at: {t:?}");
            }
        }
    }
}

#[test]
fn a_file_export_tells_hosted_plugins_the_tempo_its_last_block_played_at_through_the_tail() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip, TEMPO_RANGE};
    // A bar at 125 BPM whose tempo rises to 250 over its last ticks but one (382 to 383). At 48 kHz
    // its last block starts before the rise and ends a hair short of the bar's end, where the
    // export stops it: the tempo there is 250, but what was last played at is 125.
    let mut p = Project { tempo: 125.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("clock", 82), true);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("clock", 83), false), ..EffectSlot::default() });
    let value = |bpm: f32| (bpm - TEMPO_RANGE.0) / (TEMPO_RANGE.1 - TEMPO_RANGE.0);
    let points = vec![AutoPoint::at(0, value(125.0)), AutoPoint::at(382, value(125.0)), AutoPoint::at(383, value(250.0))];
    p.automation.push(AutomationClip { target: Target::Tempo, points, ..AutomationClip::default() });
    for (track, source) in [ClipSource::Pattern { index: 0 }, ClipSource::Automation { index: 0 }].into_iter().enumerate() {
        p.clips.push(Clip { track, start: 0, len: 4 * PPQ, offset: 0, source, muted: false, group: 0, audio: Default::default() });
    }
    let (out, body) = render_span(Arc::new(p), Arc::new(SampleBank::new()), 48000, PlayMode::Song, None, 1.0);
    assert_eq!(body, 92160, "a bar at 125 BPM");
    for uid in [82, 83] {
        let parts = clocked(uid);
        assert_eq!(parts.iter().map(|(frames, _)| frames).sum::<usize>(), out.frames(), "every frame, once");
        let played = parts.iter().take_while(|(_, t)| t.playing).count();
        let last = played.checked_sub(1).and_then(|n| parts.get(n)).map(|(_, t)| t.tempo);
        assert!(last.is_some_and(|tempo| (tempo - 125.0).abs() < 0.01), "the last block played at 125: {parts:?}");
        let tail = parts.get(played..).unwrap_or_default();
        assert!(!tail.is_empty(), "a tail: {parts:?}");
        for (_, t) in tail {
            assert!(!t.playing && (t.tempo - 125.0).abs() < 0.01, "stopped through the tail, at the tempo it last played at: {t:?}");
        }
    }
}

/// The stand-in that keeps, in [`CUED`], each block's length, how many notes start in it, and
/// whether it was told the song plays.
struct Cued;

static CUED: Mutex<Vec<(usize, usize, bool)>> = Mutex::new(Vec::new());

impl Hosted for Cued {
    fn process(&mut self, notes: &[Note], transport: &Transport, l: &mut [f32], _r: &mut [f32]) {
        let starts = notes.iter().filter(|n| n.touch == Touch::Key && n.vel > 0.0).count();
        CUED.lock().unwrap().push((l.len(), starts, transport.playing));
    }
}

#[test]
fn the_first_note_after_a_count_in_comes_in_a_block_that_says_the_song_plays() {
    // A note on the first step, and a count-in of a bar (3072 frames at 625 BPM and 8 kHz) that
    // ends inside the second block of 2048 frames.
    let mut p = Project { tempo: 625.0, ..project() };
    p.channels[0].plugin = Plugin::of_hosted(entry("cued", 76), true);
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: STEP, vel: 1.0, ..Placed::default() }]);
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.lead_in = LeadIn::Count;
    r.play();
    let mut out = vec![0.0; 2 * 2048];
    r.render(&mut out);
    r.render(&mut out);
    let cued = std::mem::take(&mut *CUED.lock().unwrap());
    assert_eq!(cued, [(2048, 0, false), (1024, 0, false), (1024, 1, true)], "the note in the block that plays");
}

#[test]
fn a_hosted_effect_works_on_its_track_and_one_that_does_not_load_passes_the_sound() {
    let mut p = project();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: 4 * STEP, vel: 1.0, ..Placed::default() }]);
    let level = |p: &Project| render_offline(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000, PlayMode::Pattern(0), 0.0).channels[0][100];
    let dry = level(&p);
    assert!(dry > 0.0);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("half", 2), false), ..EffectSlot::default() });
    assert!((level(&p) - dry * 0.5).abs() < 1e-6, "halved");
    p.mixer[0].effects[0].mix = 0.5;
    assert!((level(&p) - dry * 0.75).abs() < 1e-6, "half wet");
    p.mixer[0].effects[0].plugin = Plugin::of_hosted(entry("missing", 2), false);
    assert!((level(&p) - dry).abs() < 1e-6, "one that did not load passes the sound through");
}

#[test]
fn a_held_note_ends_with_its_note_off_and_the_copies_survive_a_new_build() {
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("held", COUNTED), true);
    let p = Arc::new(p);
    let mut r = Renderer::new(p.clone(), Arc::new(SampleBank::new()), 8000.0);
    let mut out = vec![0.0; 2 * 256];
    r.note_on(0, 60, 1.0);
    r.render(&mut out);
    assert!(out[0] > 0.0, "the held note sounds from the block it starts in");
    r.note_off(0, 60);
    r.render(&mut out);
    assert_eq!(out[0], 0.0, "and ends at the start of the block after its note off");

    let before = LOADS.load(Ordering::SeqCst);
    let rebuilt = Hosts::build(&p, 8000.0, &r.hosts());
    assert_eq!(LOADS.load(Ordering::SeqCst), before, "a build keeps the copies it can");
    assert!(Arc::ptr_eq(rebuilt.get(COUNTED).unwrap(), r.hosts().get(COUNTED).unwrap()));
    let _ = Hosts::build(&p, 16000.0, &r.hosts());
    assert_eq!(LOADS.load(Ordering::SeqCst), before + 1, "a new rate loads it again");

    let mut stored = (*p).clone();
    assert_eq!(r.hosts().store(&mut stored), 1);
    assert_eq!(stored.channels[0].plugin.hosted.as_ref().unwrap().state_bytes(), vec![0]);
}

#[test]
fn a_sub_frame_arpeggio_step_leaves_the_hosted_instrument_silent() {
    let mut p = project();
    let ch = &mut p.channels[0];
    ch.settings.gate = 0.1;
    ch.settings.arp = 1.0;
    ch.settings.arp_rate = 2.0;
    p.patterns[0].notes.insert(ch.id, vec![Placed { start: 0, len: 120, vel: 1.0, ..Placed::default() }]);
    let out = render_offline(Arc::new(p), Arc::new(SampleBank::new()), 8000, PlayMode::Pattern(0), 0.0);
    assert!(out.channels[0][100] > 0.0);
    assert!(out.channels[0][500..].iter().all(|s| *s == 0.0));
}

#[test]
fn hosted_strikes_on_the_same_pitch_release_independently() {
    let mut r = Renderer::new(Arc::new(project()), Arc::new(SampleBank::new()), 8000.0);
    let mut out = [0.0; 128];
    r.strike_on(0, 60, 0.5, 1);
    r.render(&mut out);
    let first = out[0];
    r.strike_on(0, 60, 0.25, 2);
    r.render(&mut out);
    assert!(first > 0.0 && out[0] > first);
    r.strike_off(0, 60, 1);
    r.render(&mut out);
    assert!(out[0] > 0.0 && out[0] < first, "only the quieter strike is still sounding");
    r.strike_off(0, 60, 2);
    r.render(&mut out);
    assert!(out.iter().all(|s| *s == 0.0));
}

#[test]
fn a_key_let_go_while_its_instrument_was_busy_leaves_no_note_held() {
    use loopcraft_project::envelope_controller as ev;
    // The stand-in instrument and an Envelope Controller that follows its notes.
    let mut p = project();
    let mut envelope = Plugin::new(PluginKind::EnvelopeController);
    for (param, value) in [(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0)] {
        envelope.set(param, value);
    }
    p.mixer[3].effects = vec![EffectSlot { plugin: envelope, ..EffectSlot::default() }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    let level = |r: &Renderer| r.fx.get(3).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN);
    let mut out = vec![0.0; 2 * 256];
    let shared = r.hosts().get(1).cloned();
    let Some(shared) = shared else { panic!("the stand-in is loaded") };

    // A key pressed and let go while the instrument's editor holds it: the note is never handed
    // to it, and once it is free again it plays nothing.
    {
        let _busy = shared.lock().unwrap();
        r.note_on(0, 60, 1.0);
        r.render(&mut out);
        r.render(&mut out);
        r.note_off(0, 60);
    }
    for _ in 0..10 {
        r.render(&mut out);
    }
    assert!(out.iter().all(|s| *s == 0.0), "no note is left held");
    assert!(r.pending.is_empty());
    assert!(level(&r) < 0.01, "and the controller let go: {}", level(&r));

    // A key it was handed while free, let go while busy: it is let go of once it is free.
    r.note_on(0, 62, 1.0);
    r.render(&mut out);
    assert!(out[0] > 0.0 && level(&r) > 0.5, "it sounds and the controller follows");
    {
        let _busy = shared.lock().unwrap();
        r.render(&mut out);
        r.note_off(0, 62);
        r.render(&mut out);
    }
    for _ in 0..10 {
        r.render(&mut out);
    }
    assert!(out.iter().all(|s| *s == 0.0) && r.pending.is_empty(), "its note off reached it");
    assert!(level(&r) < 0.01, "{}", level(&r));
}

/// [`project`] with an Envelope Controller on mixer track 3 that follows every note within
/// milliseconds, and its level after the last block.
fn enveloped() -> (Project, fn(&Renderer) -> f32) {
    use loopcraft_project::envelope_controller as ev;
    let mut p = project();
    let mut envelope = Plugin::new(PluginKind::EnvelopeController);
    for (param, value) in [(ev::ATTACK, 1.0), (ev::DECAY, 1.0), (ev::SUSTAIN, 1.0), (ev::RELEASE, 5.0)] {
        envelope.set(param, value);
    }
    p.mixer[3].effects = vec![EffectSlot { plugin: envelope, ..EffectSlot::default() }];
    (p, |r: &Renderer| r.fx.get(3).and_then(|chain| chain.level(0)).unwrap_or(f32::NAN))
}

/// Renders a block of 256 frames of `r`: whether the instrument still sounds at its end.
fn sounds(r: &mut Renderer) -> bool {
    let mut out = vec![0.0; 2 * 256];
    r.render(&mut out);
    out.last().is_some_and(|s| *s != 0.0)
}

#[test]
fn a_hosted_note_and_its_controller_let_go_together_whatever_the_tempo_does() {
    // A beat-long note at 120 BPM (half a second); a quarter of a second in, the tempo halves, so
    // the quarter it has left takes half a second: it ends at 0.75 s, the instrument's and the
    // controller's alike.
    let (mut p, level) = enveloped();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: 4 * STEP, vel: 1.0, ..Placed::default() }]);
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000.0);
    r.play();
    let secs = |n: usize| (n * 256) as f64 / 8000.0;
    let mut n = 0;
    while secs(n) < 0.25 {
        sounds(&mut r);
        n += 1;
    }
    r.set_project(Arc::new(Project { tempo: 60.0, ..p }));
    let mut heard = Vec::new();
    while secs(n) < 1.0 {
        let on = sounds(&mut r);
        n += 1;
        heard.push((secs(n), on, level(&r)));
    }
    for (t, on, level) in heard {
        assert_eq!(on, level > 0.5, "at {t} s the instrument {} and the controller is at {level}", if on { "sounds" } else { "is silent" });
        assert_eq!(on, t < 0.75, "at {t} s");
    }
}

#[test]
fn a_hosted_note_and_its_controller_let_go_where_a_launched_clip_is_cut() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    let (mut p, level) = enveloped();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: 3 * PPQ, vel: 1.0, ..Placed::default() }]);
    p.clips = vec![loopcraft_project::Clip {
        track: 0,
        start: 0,
        len: 4 * PPQ,
        offset: 0,
        source: loopcraft_project::ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    assert!(r.launch(0, Some(0), LaunchMode::Gate, Quantize::None).is_some());
    r.play();
    for _ in 0..8 {
        sounds(&mut r);
    }
    assert!(sounds(&mut r) && level(&r) > 0.9, "held: {}", level(&r));
    r.release(0, 0);
    sounds(&mut r);
    assert!(!sounds(&mut r), "the instrument lets go with the clip");
    assert!(level(&r) < 0.05, "and so does the controller: {}", level(&r));
    assert!(r.pending.is_empty());
}

#[test]
fn a_clip_cut_while_its_instrument_is_busy_leaves_no_note_held() {
    use loopcraft_project::perform::{LaunchMode, Quantize};
    let (mut p, level) = enveloped();
    let id = p.channels[0].id;
    p.patterns[0].notes.insert(id, vec![Placed { start: 0, len: 3 * PPQ, vel: 1.0, ..Placed::default() }]);
    p.clips = vec![loopcraft_project::Clip {
        track: 0,
        start: 0,
        len: 4 * PPQ,
        offset: 0,
        source: loopcraft_project::ClipSource::Pattern { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    }];
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    let Some(shared) = r.hosts().get(1).cloned() else { panic!("the stand-in is loaded") };
    r.mode = PlayMode::Song;
    r.perform(true, 0.0);
    assert!(r.launch(0, Some(0), LaunchMode::Gate, Quantize::None).is_some());
    // The clip's note is due while the instrument's editor holds it, and the clip is cut before
    // it is free again: the note is never handed to it.
    {
        let _busy = shared.lock().unwrap();
        r.play();
        for _ in 0..4 {
            sounds(&mut r);
        }
        r.release(0, 0);
        sounds(&mut r);
        sounds(&mut r);
    }
    let heard: Vec<bool> = (0..10).map(|_| sounds(&mut r)).collect();
    assert!(heard.iter().all(|on| !on), "no note is left held: {heard:?}");
    assert!(r.pending.is_empty());
    assert!(level(&r) < 0.01, "and the controller let go: {}", level(&r));
}

#[test]
fn a_plugin_that_reports_a_delay_is_made_up_for_on_the_paths_beside_it() {
    use loopcraft_project::Channel;
    let mut p = project();
    // Two copies of the instrument, a note each at 0.25 s: one through the late effect on track 1,
    // one straight through track 2.
    p.channels[0].insert = 1;
    p.mixer[1].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("late", 3), false), ..EffectSlot::default() });
    let other = p.add_channel(Channel { plugin: Plugin::of_hosted(entry("held", 4), true), volume: 1.0, insert: 2, ..Channel::default() }).unwrap();
    for ch in [0, other] {
        let id = p.channels[ch].id;
        p.patterns[0].notes.insert(id, vec![Placed { start: 2 * STEP, len: STEP, vel: 1.0, ..Placed::default() }]);
    }
    let out = render_offline(Arc::new(p), Arc::new(SampleBank::new()), 8000, PlayMode::Pattern(0), 0.0);
    let left = &out.channels[0];
    // Both arrive together, where the note is: the export cuts what the mix is late by.
    assert_eq!(left[1999], 0.0);
    assert!((left[2000] - 1.0).abs() < 1e-4, "both notes from the same frame: {}", left[2000]);
}

#[test]
fn a_curve_on_an_installed_plugins_parameter_reaches_the_plugin_as_each_block_starts() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip};
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("knobs", 130), true);
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("knobs", 131), false), ..EffectSlot::default() });
    let channel = p.channels[0].id;
    let curves = [
        (Target::ChannelPluginParam { channel, id: 4 }, 0.25, 0),
        (Target::EffectPluginParam { insert: 0, slot: 0, id: 5 }, 0.75, 0),
        // Over the first: the curve read last is where the parameter is left.
        (Target::ChannelPluginParam { channel, id: 4 }, 0.5, 0),
        // Not under the playhead yet.
        (Target::ChannelPluginParam { channel, id: 6 }, 1.0, 768),
    ];
    for (index, (target, value, start)) in curves.into_iter().enumerate() {
        p.automation.push(AutomationClip { target, points: vec![AutoPoint::at(0, value), AutoPoint::at(768, value)], ..AutomationClip::default() });
        p.clips.push(Clip {
            track: index,
            start,
            len: 768,
            offset: 0,
            source: ClipSource::Automation { index },
            muted: false,
            group: 0,
            audio: Default::default(),
        });
    }
    let mut r = Renderer::new(Arc::new(p), Arc::new(SampleBank::new()), 8000.0);
    let ids = |uid: u64| r.hosts().params(uid).iter().map(|param| param.id).collect::<Vec<_>>();
    assert_eq!((ids(130), ids(131), ids(99)), (vec![4, 5, 6], vec![4, 5, 6], vec![]), "the parameters each copy said it has");
    let mut out = vec![0.0; 2 * 256];
    // Stopped in song mode, at the start of the curves, they send nothing.
    r.mode = PlayMode::Song;
    r.render(&mut out);
    r.play();
    for _ in 0..3 {
        r.render(&mut out);
    }
    // Stopped again (back at the start, under the same curves): nothing more.
    r.stop();
    r.render(&mut out);
    let of = turned;
    let change = |id: u32, value: f32| hosted::Change { id, at: 0, value };
    assert_eq!(of(130), vec![vec![change(4, 0.25), change(4, 0.5)]; 3], "a block's curves in one call, in the order they are read");
    assert_eq!(of(131), vec![vec![change(5, 0.75)]; 3]);
}

#[test]
fn an_installed_effect_switched_off_under_a_curve_is_not_left_holding_its_values() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip};
    let mut p = project();
    p.mixer[0].effects.push(EffectSlot { plugin: Plugin::of_hosted(entry("knobs", 132), false), enabled: false, ..EffectSlot::default() });
    // A beat-long curve: half a second, 4000 frames.
    p.automation.push(AutomationClip {
        target: Target::EffectPluginParam { insert: 0, slot: 0, id: 4 },
        points: vec![AutoPoint::at(0, 0.3)],
        ..AutomationClip::default()
    });
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: 96,
        offset: 0,
        source: ClipSource::Automation { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    // The song goes on past it for two bars (it would go round at the curve's end otherwise).
    let pattern = ClipSource::Pattern { index: 0 };
    p.clips.push(Clip { track: 1, start: 0, len: 768, offset: 0, source: pattern, muted: false, group: 0, audio: Default::default() });
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.play();
    let mut out = vec![0.0; 2 * 4096];
    // Off all through the curve...
    for _ in 0..2 {
        r.render(&mut out);
    }
    // ...and switched on past its end: the first block it processes is handed nothing.
    p.mixer[0].effects[0].enabled = true;
    r.set_project(Arc::new(p));
    r.render(&mut out);
    assert_eq!(turned(132), Vec::<Vec<hosted::Change>>::new());
}

#[test]
fn a_curve_meant_for_a_plugin_not_loaded_yet_never_reaches_the_one_it_replaces_under_its_uid() {
    use loopcraft_project::{AutoPoint, AutomationClip, Clip};
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("knobs", 133), true);
    let channel = p.channels[0].id;
    p.automation.push(AutomationClip {
        target: Target::ChannelPluginParam { channel, id: 4 },
        points: vec![AutoPoint::at(0, 0.5), AutoPoint::at(768, 0.5)],
        ..AutomationClip::default()
    });
    p.clips.push(Clip {
        track: 0,
        start: 0,
        len: 768,
        offset: 0,
        source: ClipSource::Automation { index: 0 },
        muted: false,
        group: 0,
        audio: Default::default(),
    });
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000.0);
    r.mode = PlayMode::Song;
    r.play();
    let mut out = vec![0.0; 2 * 256];
    r.render(&mut out);
    assert_eq!(turned(133).len(), 1, "its own copy is handed the curve");

    // Another plugin under the same uid: until its copy is loaded, the old one plays on, and
    // neither its parameters nor the curve meant for the new one are taken for the new one's.
    let (old, new) = (entry("knobs", 133), Entry { path: "other.clap".into(), ..entry("knobs", 133) });
    p.channels[0].plugin = Plugin::of_hosted(new.clone(), true);
    r.set_project(Arc::new(p.clone()));
    let hosts = r.hosts();
    assert!(hosts.get(133).is_some() && hosts.params_of(&old).is_some_and(|params| params.len() == 3));
    assert!(!hosts.plays(&new) && hosts.params_of(&new).is_none());
    for _ in 0..2 {
        r.render(&mut out);
    }
    assert_eq!(turned(133), Vec::<Vec<hosted::Change>>::new(), "the old copy is handed nothing meant for the new");
    // Loaded, the new copy takes the curve.
    drop(r.set_hosts(Arc::new(Hosts::build(&p, 8000.0, &hosts))));
    assert!(r.hosts().plays(&new));
    r.render(&mut out);
    assert_eq!(turned(133), vec![vec![hosted::Change { id: 4, at: 0, value: 0.5 }]]);
}

#[test]
fn the_copy_of_the_plugin_a_uid_named_before_does_not_store_its_state_in_the_new_ones_entry() {
    let mut p = project();
    p.channels[0].plugin = Plugin::of_hosted(entry("held", 134), true);
    let mut r = Renderer::new(Arc::new(p.clone()), Arc::new(SampleBank::new()), 8000.0);
    // Another plugin under the same uid, with its own state: the old copy plays on until it loads.
    let mut new = Entry { path: "other.clap".into(), ..entry("held", 134) };
    assert!(new.set_state(&[9]));
    p.channels[0].plugin = Plugin::of_hosted(new.clone(), true);
    r.set_project(Arc::new(p.clone()));
    assert!(r.hosts().get(134).is_some() && !r.hosts().plays(&new));
    let mut stored = p.clone();
    assert_eq!(r.hosts().store(&mut stored), 0);
    assert_eq!(stored.channels[0].plugin.hosted.as_ref().unwrap().state_bytes(), vec![9], "the new one keeps its own state");
}
