//! What the app does with its audio input beside capturing takes (`LoopcraftApp::record_audio`):
//! what a host says of its devices' latency, how a take is corrected for it, input monitoring,
//! the input's level and clip light, and the measurement of the round trip.
//!
//! Latency. A take is late by the output's latency, the input's and the master's plugin delay
//! ([`reported`]); the recording offset of the preferences is added on top, and the sum is cut
//! from the head of the take when it is kept (`loopcraft_engine::recording` says what that leaves).
//! The measurement plays a short sweep through the output (as a browser preview, past the mixer)
//! while a take runs, and finds it in the take (`loopcraft_dsp::delay_of`): what it finds is the
//! whole round trip as a take meets it, so the offset it offers is that less what is reported.

use std::sync::Arc;

use loopcraft_audio::MonitorRing;
use loopcraft_dsp::AudioBuffer;
use loopcraft_engine::prefs;
use loopcraft_engine::recording::Take;
use serde_json::{Value, json};

use crate::LoopcraftApp;

/// A delay as a host reports it: frames at the rate they are counted at.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Latency {
    pub frames: u32,
    pub rate: u32,
}

impl Latency {
    pub fn secs(self) -> f64 {
        if self.rate == 0 { 0.0 } else { f64::from(self.frames) / f64::from(self.rate) }
    }
}

/// What a host can say of the chosen audio input: how many channels it has, and its rate and
/// latency (none before the device has run).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputInfo {
    pub channels: u16,
    pub latency: Latency,
}

/// What a host is asked to monitor: input channel `channel` (and the next one, as a stereo
/// pair) goes into `ring` frame by frame, as long as the input runs at the output's `rate`.
pub struct Monitored {
    pub ring: Arc<MonitorRing>,
    pub channel: usize,
    pub stereo: bool,
    pub rate: u32,
}

/// At this level the input has clipped: what a converter gives for anything louder is full scale.
const CLIP: f32 = 0.999;
/// How long the measurement listens for its sweep, and the longest round trip it finds, in seconds.
const LISTEN_SECS: f64 = 1.0;
const MAX_ROUND_TRIP_SECS: f64 = 0.75;

#[derive(Default)]
pub(crate) struct State {
    /// The loudest the input was since the frame before, while it is open (a take, monitoring).
    pub level: f32,
    /// The input has clipped since the light was last put out.
    pub clipped: bool,
    /// What the host says of the input, asked when the settings change and after a take.
    pub input: Option<InputInfo>,
    /// What the host was last asked to monitor, and what that was decided from: the switch, the
    /// preferences' revision, whether the settings window shows and the times the output opened
    /// (it may have come back at another rate).
    monitoring: Option<Value>,
    pub seen: Option<(bool, u64, bool, u64)>,
    /// The take in progress: when it began, and the loop the song was in.
    pub started: f64,
    /// How long it may be (seconds), as its file was told when it began: an output that comes back
    /// at another rate does not change it.
    pub longest: f64,
    pub lap: Option<(u32, u32)>,
    /// `lap` is the whole song (no loop region or marker): with Loop record turned off before
    /// Stop, the take is kept whole rather than cut to its first pass.
    pub whole: bool,
    /// The measurement in progress listens until then, then looks for its sweep in what was heard
    /// on a thread of its own (a cross-correlation of a second of sound is a hitch where it is
    /// drawn); and what the last one found, in seconds.
    pub measuring: Option<f64>,
    pub analysis: Option<std::thread::JoinHandle<Result<f64, String>>>,
    /// The frame that started the analysis, and the frame now (passes a frame reruns share one).
    analysing_since: u64,
    pub frame: u64,
    pub measured: Option<Result<f64, String>>,
}

/// The channels of a take the input settings ask for: channel `first` (the device's first when
/// it has no such channel), with the next one when `stereo`. One channel stays one (a mono file)
/// or, with `mono_files` off, is both sides of a stereo file.
pub(crate) fn chosen(mut audio: AudioBuffer, first: usize, stereo: bool, mono_files: bool) -> AudioBuffer {
    let first = if first < audio.channels.len() { first } else { 0 };
    audio.channels = audio.channels.into_iter().skip(first).take(if stereo { 2 } else { 1 }).collect();
    if audio.channels.len() == 1 && !mono_files {
        audio.channels.extend_from_within(..);
    }
    audio
}

/// Seconds by which a take is late as far as anyone says: the output's latency, the input's and
/// the master's plugin delay.
pub(crate) fn reported(app: &LoopcraftApp) -> f64 {
    let devices = app.settings.output_latency().map_or(0.0, Latency::secs) + app.rec.input.map_or(0.0, |input| input.latency.secs());
    devices + app.session.with_renderer(|r| r.latency() as f64 / f64::from(r.sample_rate().max(1.0)))
}

impl LoopcraftApp {
    /// How the take that capture began at `pos` (ticks) is kept: where its clip starts, and
    /// what is cut from it. A playhead between two ticks is made up for in frames, so the clip
    /// starts on the next tick with the sound that belongs there.
    pub(crate) fn take_plan(&mut self, pos: f64, rate: u32, waited: bool) -> (u32, Take) {
        self.rec.input = self.recorder.as_mut().and_then(|recorder| recorder.input());
        let prefs = self.session.record;
        let start = pos.ceil();
        let lead = self.session.secs_at(start) - self.session.secs_at(pos);
        // A take the first sound began is put where the song started, as it is.
        let late = if waited { 0.0 } else { reported(self) + prefs::stored().record_offset_ms / 1000.0 + lead };
        let take = Take {
            compensation: (late * f64::from(rate)).round() as i64,
            punch: prefs.punch.then(|| self.session.view.arrange.time.or_else(|| self.session.looped(pos))).flatten(),
            lap: self.rec.lap.filter(|_| prefs.loop_record || !self.rec.whole),
            stack: prefs.loop_record,
            rate: self.session.with_renderer(|r| r.sample_rate()) as u32,
        };
        // Starting on (or rounding up to) the end of a lap: the song has wrapped, so the first
        // retained frame is at the next lap's start.
        let clip_start = match take.lap {
            Some((from, to)) if start == f64::from(to) => from,
            _ => start as u32,
        };
        (clip_start, take)
    }

    /// Once a frame: the input's level, the clip light, the take that has run its longest, and
    /// what the host monitors, which follows the switch and the input settings.
    pub(crate) fn follow_input(&mut self) {
        if self.session.monitor_input && self.recorder.is_none() {
            self.exec("options.monitorInput", json!({"on": false}));
            self.status = "Monitoring needs an audio input: it is not available in this version of LoopCraft".into();
        }
        self.rec.level = self.recorder.as_mut().map_or(0.0, |recorder| recorder.level());
        self.rec.clipped |= self.rec.level >= CLIP;
        if let Some(info) = self.recorder.as_mut().and_then(|recorder| recorder.poll_input()) {
            self.rec.input = info;
        }
        self.end_measurement();
        if self.take.is_some() && self.now - self.rec.started >= self.rec.longest {
            self.end_take();
            if self.status.is_empty() {
                let minutes = (self.rec.longest / 60.0) as u64;
                self.status = format!("The take reached {minutes} minutes, the longest LoopCraft records: it was kept, and recording stopped");
            }
        }
        let key = (self.session.monitor_input, prefs::revision(), self.session.view.settings.is_some(), self.settings.outputs);
        // The input is not reopened under a take.
        if self.rec.seen == Some(key) || self.take.is_some() || self.rec.measuring.is_some() {
            return;
        }
        self.rec.seen = Some(key);
        let Some(recorder) = self.recorder.as_mut() else { return };
        let (saved, rate) = (prefs::stored(), self.session.with_renderer(|r| (r.sample_rate() as u32, r.monitor_ring())));
        let wanted = key.0.then(|| json!([saved.input_device, saved.input_channel, saved.input_stereo, rate.0]));
        let mut failed = None;
        if wanted != self.rec.monitoring {
            if self.rec.monitoring.take().is_some() {
                let _ = recorder.monitor(None);
            }
            if wanted.is_some() {
                rate.1.set_rate(rate.0);
                let to = Monitored { ring: rate.1, channel: saved.input_channel as usize, stereo: saved.input_stereo, rate: rate.0 };
                match recorder.monitor(Some(to)) {
                    Ok(()) => self.rec.monitoring = wanted,
                    Err(e) => failed = Some(e),
                }
            }
        }
        // Only query input capabilities when monitoring or the settings window needs them: on
        // Linux/ALSA querying default_input_config opens the capture PCM and must not touch the
        // audio server during initial startup.
        if (key.0 || key.2)
            && let Some(info) = recorder.start_input_probe()
        {
            self.rec.input = info;
        }
        if let Some(e) = failed {
            self.exec("options.monitorInput", json!({"on": false}));
            self.status = format!("Input monitoring: {e}");
        }
    }

    /// Starts capturing a take into a new file of the recordings folder (see `AudioRecorder`).
    pub(crate) fn start_capture(&mut self) -> Result<(), String> {
        let file = self.session.take_file().map_err(|e| e.to_string())?;
        self.rec.longest = file.longest();
        self.recorder.as_mut().ok_or("this version of LoopCraft has no audio input")?.start(file)
    }

    /// Settings ▸ Audio ▸ Measure round trip: starts a take and plays the sweep into it.
    pub(crate) fn measure_round_trip(&mut self) {
        if self.take.is_some() || self.transport.playing || self.rec.measuring.is_some() || self.rec.analysis.is_some() {
            self.rec.measured = Some(Err("Stop the song first: the measurement needs the input and the output to itself".into()));
            return;
        }
        if self.recorder.is_none() {
            self.rec.measured = Some(Err("This version of LoopCraft has no audio input".into()));
            return;
        }
        match self.start_capture() {
            Ok(()) => {
                let rate = self.session.with_renderer(|r| r.sample_rate()) as u32;
                let sweep = Arc::new(AudioBuffer { sample_rate: rate, channels: vec![loopcraft_dsp::sweep(rate)] });
                let before = self.session.with_renderer(|r| r.preview(Some(sweep)));
                drop(before);
                (self.rec.measuring, self.rec.measured) = (Some(self.now + LISTEN_SECS), None);
            }
            Err(e) => self.rec.measured = Some(Err(format!("The audio input did not open: {e}"))),
        }
    }

    /// Ends the measurement when it has listened long enough: the sweep is looked for in what
    /// the chosen input channel heard, on a thread of its own, and what it finds is taken up in
    /// a frame after.
    fn end_measurement(&mut self) {
        // Taken up in a frame after the one that started it: a pass the frame reruns is the same frame.
        if self.rec.analysis.as_ref().is_some_and(std::thread::JoinHandle::is_finished) && self.rec.frame > self.rec.analysing_since {
            let done = self.rec.analysis.take().map(|job| job.join().unwrap_or_else(|_| Err("The measurement failed".into())));
            self.rec.measured = done;
        }
        if !self.rec.measuring.is_some_and(|until| self.now >= until) || self.recorder.as_ref().is_some_and(|input| !input.measurement_ready()) {
            return;
        }
        self.rec.measuring = None;
        let Some(recorder) = self.recorder.as_mut() else { return };
        // (The file the take went to goes as soon as it is read.)
        let (heard, channel) = (recorder.stop().and_then(|mut file| file.read().map_err(|e| e.to_string())), prefs::stored().input_channel as usize);
        self.rec.input = recorder.input();
        let find = move || {
            heard.and_then(|audio| {
                let (rate, audio) = (audio.sample_rate, chosen(audio, channel, false, true));
                let found = audio
                    .channels
                    .first()
                    .and_then(|heard| loopcraft_dsp::delay_of(&loopcraft_dsp::sweep(rate), heard, (f64::from(rate) * MAX_ROUND_TRIP_SECS) as usize));
                let nothing = "Nothing heard. Join output and input with a cable, or hold the microphone to the speaker.";
                found.map(|frames| frames as f64 / f64::from(rate.max(1))).ok_or_else(|| nothing.to_string())
            })
        };
        match std::thread::Builder::new().name("lc-round-trip".into()).spawn(find) {
            Ok(job) => (self.rec.analysis, self.rec.analysing_since) = (Some(job), self.rec.frame),
            Err(e) => self.rec.measured = Some(Err(format!("The measurement could not run: {e}"))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use loopcraft_engine::Session;
    use loopcraft_engine::recording::longest_take_secs;

    use super::*;
    use crate::rig::{Rig, sandbox};
    use crate::{AudioRecorder, AudioSettingsHost, TakeFile};

    const RATE: u32 = 48000;
    /// The fake devices' latencies in frames: what is played is heard `OUT` late, and what is
    /// played to it arrives `IN` later again.
    const OUT: u32 = 480;
    const IN: u32 = 256;

    /// What the fake input is told and what it answers with.
    #[derive(Default)]
    struct Deck {
        /// What a take hears (written to its file when it stops), the device's rate, and whether it opens at all.
        heard: AudioBuffer,
        closed: bool,
        file: Option<TakeFile>,
        level: f32,
        starts: usize,
        /// What it was asked to monitor: channel, stereo and rate; and the ring it was handed.
        monitored: Vec<Option<(usize, bool, u32)>>,
        ring: Option<Arc<MonitorRing>>,
        /// The output came back by itself, and has not said so yet.
        back: bool,
    }

    #[derive(Clone, Default)]
    struct Input(Rc<RefCell<Deck>>);

    impl AudioRecorder for Input {
        fn start(&mut self, mut file: TakeFile) -> Result<(), String> {
            let mut deck = self.0.borrow_mut();
            deck.starts += 1;
            if deck.closed {
                return Err("no audio input device".into());
            }
            file.begin(deck.heard.channels.len() as u16, deck.heard.sample_rate);
            deck.file = Some(file);
            Ok(())
        }

        fn stop(&mut self) -> Result<TakeFile, String> {
            let mut deck = self.0.borrow_mut();
            let mut file = deck.file.take().ok_or("no take is being recorded")?;
            let heard = &deck.heard;
            let interleaved: Vec<f32> = (0..heard.frames()).flat_map(|i| heard.channels.iter().map(move |c| c[i])).collect();
            file.write(&interleaved);
            Ok(file)
        }

        fn level(&mut self) -> f32 {
            self.0.borrow().level
        }

        fn input(&mut self) -> Option<InputInfo> {
            let deck = self.0.borrow();
            Some(InputInfo { channels: 4, latency: Latency { frames: IN * deck.heard.sample_rate.max(RATE) / RATE, rate: deck.heard.sample_rate.max(RATE) } })
        }

        fn monitor(&mut self, to: Option<Monitored>) -> Result<(), String> {
            let mut deck = self.0.borrow_mut();
            if to.as_ref().is_some_and(|to| to.rate != RATE) {
                return Err("the input runs at another rate than the output".into());
            }
            deck.monitored.push(to.as_ref().map(|to| (to.channel, to.stereo, to.rate)));
            deck.ring = to.map(|to| to.ring);
            Ok(())
        }
    }

    /// An output that says how late it is.
    struct Output(Input);

    impl AudioSettingsHost for Output {
        fn outputs(&self) -> Vec<String> {
            vec!["Speakers".into()]
        }

        fn inputs(&self) -> Vec<String> {
            vec!["Interface".into()]
        }

        fn apply(&mut self, _: &prefs::Prefs) -> Result<String, String> {
            Ok("Speakers\n48000 Hz, 2 ch".into())
        }

        fn poll(&mut self) -> Option<Result<String, String>> {
            std::mem::take(&mut self.0.0.borrow_mut().back).then(|| Ok("Speakers".into()))
        }

        fn latency(&self) -> Option<Latency> {
            Some(Latency { frames: OUT, rate: RATE })
        }
    }

    /// The app in the headless harness with the fake devices, in song mode at 120 BPM (250 frames
    /// a tick), its project "saved" in a folder of its own.
    fn rig(name: &str) -> (Rig, Input, std::path::PathBuf) {
        let dir = sandbox(name);
        let mut session = Session::default();
        session.path = Some(dir.join("song.loopproj").to_string_lossy().into_owned());
        let input = Input::default();
        input.0.borrow_mut().heard.sample_rate = RATE;
        let (host, output) = (input.clone(), Output(input.clone()));
        let mut rig = Rig::hosted(session, 0.01, move |mut app| {
            app.attach_audio_recorder(Box::new(host));
            app.attach_audio_settings(Box::new(output));
            app
        });
        rig.run("transport.tempo", json!({"bpm": 120}));
        rig.run("transport.mode", json!({"mode": "song"}));
        (rig, input, dir)
    }

    #[test]
    fn tempo_menu_explains_when_half_speed_is_suspended() {
        use egui::accesskit::{Role, Toggled};
        use egui_kittest::kittest::{NodeT, Queryable};

        let (mut rig, _, dir) = rig("half-speed-menu");
        let checked = |rig: &Rig, label: &str| {
            let entry = rig.h.get_by_role_and_label(Role::MenuItemCheckBox, label);
            assert_eq!(entry.accesskit_node().toggled(), Some(Toggled::True));
        };
        rig.run("options.recordAudio", json!({"on": true}));
        rig.click("transport.record");
        let tempo = rig.rect("transport.tempo").center();
        rig.pick(tempo, "transport.tempo.menu", "halfSpeed");
        assert!(rig.h.query_by_role_and_label(Role::Menu, "Edit").is_none(), "the field must not leave a second menu open");
        rig.click_at(tempo, json!({"button": "secondary"}));
        checked(&rig, "Half speed (suspended while audio recording is armed)");
        rig.key("Escape");
        rig.click("transport.record");
        rig.click_at(tempo, json!({"button": "secondary"}));
        checked(&rig, "Half speed");
        assert!(rig.app().session.with_renderer(|r| r.half_speed()));
        drop(rig);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Silence at `rate` with a click `at` frames in, on the channel `on` of `of`.
    fn click(rate: u32, frames: usize, at: usize, on: usize, of: usize) -> AudioBuffer {
        let mut channels = vec![vec![0.0; frames]; of];
        channels[on][at] = 0.9;
        AudioBuffer { sample_rate: rate, channels }
    }

    /// One take: Record and Play from `from`, `secs` of song, Stop. What the input "heard" is `heard`.
    fn record(rig: &mut Rig, input: &Input, from: impl Into<f64>, secs: f64, heard: AudioBuffer) {
        input.0.borrow_mut().heard = heard;
        let tick: f64 = from.into();
        rig.run("transport.seek", json!({"tick": tick}));
        rig.run("tools.recordAudio", json!({}));
        rig.send("harness.advance", json!({"seconds": secs}));
        rig.run("transport.stop", json!({}));
        assert!(rig.app().take.is_none(), "{}", rig.app().status);
    }

    /// The last take: the frame its click is at per channel, its rate, and where and on which track its clip is.
    fn landed(rig: &Rig) -> (Vec<Option<usize>>, u32, u32, usize) {
        let session = &rig.app().session;
        let (ch, clip) = (session.project.channels.last().unwrap(), session.project.clips.last().unwrap());
        let kept = session.sample(&ch.plugin.sample).unwrap();
        (kept.channels.iter().map(|c| c.iter().position(|s| s.abs() > 0.5)).collect(), kept.sample_rate, clip.start, clip.track)
    }

    #[test]
    fn a_click_played_to_the_song_lands_on_the_beat_and_late_by_the_round_trip_without_compensation() {
        let (mut rig, input, dir) = rig("round-trip");
        // Capture begins at the first beat; the performer hits the second one as they hear it
        // (`OUT` late), and it reaches the take `IN` later: 24000 frames a beat.
        let (beat, late) = (24000, (OUT + IN) as usize);
        record(&mut rig, &input, 96, 1.0, click(RATE, 48000, beat + late, 0, 1));
        assert_eq!(landed(&rig), (vec![Some(beat)], RATE, 96, 0), "on the beat, to the sample");
        // The recording offset is added on top: 2 ms earlier is 96 frames; taking the reported
        // latency back out leaves the click exactly as late as the round trip.
        rig.run("options.set", json!({"record_offset_ms": 2.0}));
        record(&mut rig, &input, 96, 1.0, click(RATE, 48000, beat + late, 0, 1));
        assert_eq!(landed(&rig).0, [Some(beat - 96)]);
        rig.run("options.set", json!({"record_offset_ms": -f64::from(OUT + IN) * 1000.0 / f64::from(RATE)}));
        record(&mut rig, &input, 96, 1.0, click(RATE, 48000, beat + late, 0, 1));
        assert_eq!(landed(&rig).0, [Some(beat + late)]);
        rig.run("options.set", json!({"record_offset_ms": 0.0}));

        // An input at another rate than the output: compensated in its own time, kept at the output's.
        let at = (beat + late) * 441 / 480;
        record(&mut rig, &input, 96, 1.0, click(44100, 44100, at, 0, 1));
        let (found, rate, ..) = landed(&rig);
        let kept = rig.app().session.sample(&rig.app().session.project.channels.last().unwrap().plugin.sample).unwrap().clone();
        let loudest = kept.channels[0].iter().enumerate().max_by(|a, b| a.1.abs().total_cmp(&b.1.abs())).unwrap().0;
        assert!(found.len() == 1 && rate == RATE && loudest.abs_diff(beat) <= 1, "the click is at {loudest}");

        // The channels the settings pick: the third alone as a mono file, as both sides of a
        // stereo one, and the third and fourth as a pair.
        let four = || {
            let mut heard = click(RATE, 48000, beat + late, 2, 4);
            heard.channels[3][late + 100] = 0.9;
            heard
        };
        rig.run("options.set", json!({"input_channel": 2, "input_stereo": false}));
        record(&mut rig, &input, 96, 1.0, four());
        assert_eq!(landed(&rig).0, [Some(beat)]);
        rig.run("options.set", json!({"mono_files": false}));
        record(&mut rig, &input, 96, 1.0, four());
        assert_eq!(landed(&rig).0, [Some(beat), Some(beat)]);
        rig.run("options.set", json!({"input_stereo": true}));
        record(&mut rig, &input, 96, 1.0, four());
        assert_eq!(landed(&rig).0, [Some(beat), Some(100)]);
        // A channel the device does not have is its first.
        rig.run("options.set", json!({"input_channel": 9, "input_stereo": false, "mono_files": true}));
        record(&mut rig, &input, 96, 1.0, click(RATE, 48000, beat + late, 0, 2));
        assert_eq!(landed(&rig).0, [Some(beat)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punch_keeps_the_region_loop_recording_stacks_takes_and_the_armed_track_gets_them() {
        let (mut rig, input, dir) = rig("punch");
        let counted = |frames: usize| AudioBuffer { sample_rate: RATE, channels: vec![(0..frames).map(|n| 0.9 * (n % 1000 == 0) as u8 as f32).collect()] };
        let late = (OUT + IN) as usize;
        // Punch between the second and the third beat, the take begun at the start: pre-roll
        // plays, and only the region is kept, at its start.
        rig.run("options.punch", json!({"on": true}));
        rig.run("playlist.selectTime", json!({"start": 96, "end": 192}));
        rig.click("playlist.track2.arm");
        assert_eq!(rig.app().session.view.arrange.armed, Some(2));
        record(&mut rig, &input, 0, 1.5, click(RATE, 72000, 24000 + late + 7, 0, 1));
        let (found, _, start, track) = landed(&rig);
        assert_eq!((found, start, track), (vec![Some(7)], 96, 2));
        let session = &rig.app().session;
        assert_eq!(session.sample(&session.project.channels.last().unwrap().plugin.sample).unwrap().frames(), 24000);
        assert_eq!(session.project.channels.last().unwrap().name, "Track 3 take 1");
        rig.run("options.punch", json!({"on": false}));
        rig.run("playlist.selectTime", json!({}));

        // Round a loop of two beats three times and a bit: a take per pass, stacked on the armed
        // track, the last one playing.
        let clips = rig.app().session.project.clips.len();
        rig.run("transport.loop", json!({"start": 96, "end": 288}));
        record(&mut rig, &input, 96, 3.5, counted(late + 3 * 48000 + 24000));
        let project = rig.app().session.project.clone();
        let stacked: Vec<_> = project.clips[clips..].iter().map(|clip| (clip.start, clip.track, clip.muted, clip.group != 0)).collect();
        assert_eq!(stacked, [(96, 2, true, true), (96, 2, true, true), (96, 2, true, true), (96, 2, false, true)]);
        // The clip menu of the one on top makes the next take the one that plays (round to the
        // first), and lets the others go.
        let (top, fourth) = (format!("playlist.clip.{}", clips + 3), project.clips[clips + 3].source.clone());
        rig.run("playlist.zoomSelection", json!({"clips": [clips + 3]}));
        rig.click(&format!("{top}.menu"));
        rig.click("playlist.menu.nextTake");
        let now = rig.app().session.project.clone();
        assert_eq!(now.clips[clips..].iter().map(|clip| clip.muted).collect::<Vec<_>>(), [true, true, true, false]);
        assert!(now.clips[clips + 3].source == project.clips[clips].source && now.clips[clips + 2].source == fourth, "the first pass plays, on top");
        rig.click(&format!("{top}.menu"));
        rig.click("playlist.menu.deleteOtherTakes");
        let left = rig.app().session.project.clone();
        assert!(left.clips.len() == clips + 1 && left.clips[clips].source == project.clips[clips].source && left.clips[clips].group == 0);
        // The light goes out where it went on.
        rig.click("playlist.track2.arm");
        assert_eq!(rig.app().session.view.arrange.armed, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loop_recording_over_the_whole_song_makes_a_take_of_each_pass() {
        let (mut rig, input, dir) = rig("whole-song");
        // Five seconds once the round trip is cut, each frame saying which it is.
        let late = (OUT + IN) as usize;
        let heard = |trim: usize| AudioBuffer {
            sample_rate: RATE,
            channels: vec![(0..trim + 5 * RATE as usize).map(|n| n.saturating_sub(trim) as f32 / 1e6).collect()],
        };
        // No End marker: the armed song plays on, and the take is one.
        record(&mut rig, &input, 0, 5.0, heard(late));
        let project = rig.app().session.project.clone();
        assert_eq!((project.clips.len(), project.clips[0].group, project.clips[0].start), (1, 0, 0));
        rig.run("edit.undo", json!({}));

        // A one-bar song (two seconds at 120 BPM) that wraps at its end: a take per pass.
        rig.run("marker.add", json!({"tick": 384, "kind": "end"}));
        let steps = rig.app().session.history().0.len();
        record(&mut rig, &input, 0, 5.0, heard(late));
        // Each take: where it starts, whether it is muted, its length and the frame it begins with.
        let takes = |session: &Session| -> Vec<(u32, bool, usize, usize)> {
            let of = |clip: &loopcraft_project::Clip| {
                let loopcraft_project::ClipSource::Audio { channel } = clip.source else { panic!("not audio") };
                let kept = session.sample(&session.project.channels.iter().find(|ch| ch.id == channel).unwrap().plugin.sample).unwrap();
                (clip.start, clip.muted, kept.frames(), (kept.channels[0][0] * 1e6).round() as usize)
            };
            session.project.clips.iter().map(of).collect()
        };
        let two = 2 * RATE as usize;
        let expected = [(0, true, two, 0), (0, true, two, two), (0, false, RATE as usize, 2 * two)];
        assert_eq!(takes(&rig.app().session), expected);
        let group = rig.app().session.project.clips[0].group;
        assert!(group != 0 && rig.app().session.project.clips.iter().all(|clip| clip.group == group));
        // Cycling the takes plays each pass's audio in turn.
        rig.run("playlist.useTake", json!({"clip": 2, "step": 1}));
        assert_eq!(takes(&rig.app().session)[2], (0, false, two, 0));
        rig.run("playlist.useTake", json!({"clip": 2, "step": 1}));
        assert_eq!(takes(&rig.app().session)[2], (0, false, two, two));
        // Saved and opened again, the group and the take that plays are kept.
        let saved = dir.join("whole.loopproj").to_string_lossy().into_owned();
        rig.run("file.save", json!({"path": saved}));
        let mut opened = Session::default();
        opened.execute("file.open", &json!({"path": saved})).unwrap();
        assert_eq!(takes(&opened), takes(&rig.app().session));
        assert!(opened.project.clips.iter().all(|clip| clip.group == group));
        // One undo of the recording (after the two picks) takes all three away.
        rig.run("edit.undo", json!({}));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.history().0.len(), steps + 1);
        rig.run("edit.undo", json!({}));
        assert!(rig.app().session.project.clips.is_empty() && rig.app().session.history().0.len() == steps);

        // The half tick before the wrap (125 frames) is trimmed along with the round trip.
        record(&mut rig, &input, 383.5, 5.0, heard(late + 125));
        assert_eq!(takes(&rig.app().session), expected);
        let clips = &rig.app().session.project.clips;
        assert!(clips[0].group != 0 && clips.iter().all(|clip| clip.group == clips[0].group));
        rig.run("edit.undo", json!({}));
        // Starting right on the End marker, the song has already wrapped: the same three takes.
        record(&mut rig, &input, 384, 5.0, heard(late));
        assert_eq!(takes(&rig.app().session), expected);
        let clips = &rig.app().session.project.clips;
        assert!(clips[0].group != 0 && clips.iter().all(|clip| clip.group == clips[0].group));
        rig.run("edit.undo", json!({}));
        // Started past the End marker, the song wraps before it plays: the same three takes.
        record(&mut rig, &input, 480, 5.0, heard(late));
        assert_eq!(takes(&rig.app().session), expected);
        rig.run("edit.undo", json!({}));

        // Loop record off keeps the whole recording as one clip, also when turned off during the take.
        let whole = [(0, false, 5 * RATE as usize, 0)];
        rig.run("options.loopRecord", json!({"on": false}));
        record(&mut rig, &input, 0, 5.0, heard(late));
        assert_eq!(takes(&rig.app().session), whole);
        rig.run("edit.undo", json!({}));
        rig.run("options.loopRecord", json!({"on": true}));
        input.0.borrow_mut().heard = heard(late);
        rig.run("transport.seek", json!({"tick": 0}));
        rig.run("tools.recordAudio", json!({}));
        rig.send("harness.advance", json!({"seconds": 5.0}));
        rig.run("options.loopRecord", json!({"on": false}));
        rig.run("transport.stop", json!({}));
        assert_eq!(takes(&rig.app().session), whole);
        rig.run("edit.undo", json!({}));

        // A loop region still wins over the song's end: a take a pass with Loop record on, the first pass alone with it off.
        rig.run("transport.loop", json!({"start": 0, "end": 192}));
        record(&mut rig, &input, 0, 5.0, heard(late));
        assert_eq!(takes(&rig.app().session), [(0, false, RATE as usize, 0)]);
        rig.run("edit.undo", json!({}));
        rig.run("options.loopRecord", json!({"on": true}));
        record(&mut rig, &input, 0, 5.0, heard(late));
        assert_eq!(rig.app().session.project.clips.len(), 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn monitoring_follows_the_switch_and_the_input_settings_and_the_meter_shows_clipping() {
        let (mut rig, input, dir) = rig("monitor");
        assert!(input.0.borrow().monitored.is_empty() && !rig.app().session.monitor_input, "off until asked for");
        rig.run("options.monitorInput", json!({}));
        rig.frames(2);
        assert_eq!(input.0.borrow().monitored, [Some((0, true, RATE))]);
        // What the input hands the ring comes out of the output, through the track chosen.
        let ring = input.0.borrow().ring.clone().unwrap();
        (0..4096).for_each(|_| ring.push(0.25, 0.25));
        let mut out = [0.0f32; 2048];
        rig.app().session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().all(|s| *s == 0.25));
        rig.run("mixer.set", json!({"insert": 3, "volume": 0.5}));
        rig.run("options.set", json!({"monitor_track": 3, "input_channel": 1, "input_stereo": false}));
        rig.frames(2);
        assert_eq!(input.0.borrow().monitored[1..], [None, Some((1, false, RATE))], "another channel: the input is asked again");
        (0..4096).for_each(|_| ring.push(0.25, 0.25));
        rig.app().session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().all(|s| (*s - 0.125).abs() < 1e-6), "{}", out[0]);

        // The settings show the input's channels and its level; full scale lights the clip
        // light, which stays lit until it is clicked.
        rig.run("options.audio", json!({}));
        assert!(rig.has("settings.audio.monitor") && rig.has("settings.audio.level") && rig.app().rec.input.is_some_and(|i| i.channels == 4));
        input.0.borrow_mut().level = 1.0;
        rig.frames(2);
        input.0.borrow_mut().level = 0.1;
        rig.frames(2);
        assert!(rig.app().rec.clipped && rig.app().rec.level == 0.1);
        let meter = rig.rect("settings.audio.level");
        let clip = rig.rect("settings.audio.level.clip");
        let track = rig.rect("settings.audio.monitorTrack");
        assert!(clip.height() >= track.height() && clip.width() >= track.height(), "clear clip should be a control-sized target: {clip:?} beside {track:?}");
        assert!(meter.contains_rect(clip) && meter.width() > clip.width() * 2.0 && !meter.intersects(track), "the level needs room beside the clip light");
        rig.click("settings.audio.level.clip");
        assert!(!rig.app().rec.clipped);
        // Switched off from the settings, nothing is passed on any more.
        rig.click("settings.audio.monitor");
        rig.frames(2);
        assert!(!rig.app().session.monitor_input && input.0.borrow().monitored.last() == Some(&None));
        (0..4096).for_each(|_| ring.push(0.25, 0.25));
        rig.app().session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().all(|s| *s == 0.0), "nothing leaks");

        // The output comes back by itself at another rate: the input is not played at the wrong
        // pitch, even before a frame is drawn, and then monitoring says why it ended.
        rig.run("options.monitorInput", json!({"on": true}));
        rig.frames(2);
        rig.app().session.with_renderer(|r| r.set_sample_rate(44100.0));
        (0..4096).for_each(|_| ring.push(0.25, 0.25));
        rig.app().session.with_renderer(|r| r.render(&mut out));
        assert!(out.iter().all(|s| *s == 0.0), "played at another rate than it was captured at");
        input.0.borrow_mut().back = true;
        rig.frames(3);
        assert!(!rig.app().session.monitor_input && rig.app().status.contains("another rate"), "{}", rig.app().status);
        assert_eq!(input.0.borrow().monitored.last(), Some(&None), "the input is let go of");
        rig.h.state_mut().status.clear();

        // An input that cannot be monitored says why, and the switch goes back off.
        rig.app().session.with_renderer(|r| r.set_sample_rate(44100.0));
        rig.run("options.monitorInput", json!({"on": true}));
        rig.frames(2);
        assert!(!rig.app().session.monitor_input && rig.app().status.contains("another rate"), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs the frames of a measurement: it listens, then looks for its sweep on a thread of its
    /// own while the frames go on (the window says so), and what it found comes with a frame after.
    fn measured(rig: &mut Rig) -> Result<f64, String> {
        for _ in 0..1000 {
            if rig.app().rec.measuring.is_none() {
                break;
            }
            rig.frames(1);
        }
        assert!(rig.app().rec.analysis.is_some() && rig.app().rec.measured.is_none(), "found off the thread that draws");
        for _ in 0..1000 {
            if rig.app().rec.measured.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
            rig.frames(1);
        }
        assert!(rig.app().rec.analysis.is_none());
        rig.app().rec.measured.clone().unwrap()
    }

    #[test]
    fn the_round_trip_is_measured_and_offered_as_the_recording_offset() {
        let (mut rig, input, dir) = rig("measure");
        rig.run("options.audio", json!({}));
        // The sweep comes back 1000 frames after the take began: 20.83 ms, of which the devices
        // report 736 frames (15.33 ms).
        let mut heard = vec![0.0; RATE as usize];
        heard.iter_mut().skip(1000).zip(loopcraft_dsp::sweep(RATE)).for_each(|(h, s)| *h = s * 0.3);
        input.0.borrow_mut().heard = AudioBuffer { sample_rate: RATE, channels: vec![heard] };
        rig.click("settings.audio.measure");
        assert!(rig.app().rec.measuring.is_some() && rig.app().session.with_renderer(|r| r.preview_pos()).is_some(), "listening, the sweep playing");
        let found = measured(&mut rig).unwrap();
        assert!((found - 1000.0 / f64::from(RATE)).abs() < 1e-9, "{found}");
        // Taking the offer sets the offset to what is not reported, and a take then lands on the beat.
        rig.click("settings.audio.useMeasured");
        let offset = rig.app().session.prefs().record_offset_ms;
        assert!((offset - 5.5).abs() < 1e-9 && rig.app().rec.measured.is_none(), "{offset}");
        record(&mut rig, &input, 96, 1.0, click(RATE, 48000, 24000 + 1000, 0, 1));
        assert_eq!(landed(&rig).0, [Some(24000)]);

        // Silence is "nothing heard", and no offer; an input that does not open says so.
        input.0.borrow_mut().heard = AudioBuffer { sample_rate: RATE, channels: vec![vec![0.0; RATE as usize]] };
        rig.click("settings.audio.measure");
        assert!(measured(&mut rig).unwrap_err().contains("Nothing heard"));
        rig.frames(2);
        assert!(!rig.has("settings.audio.useMeasured"));
        input.0.borrow_mut().closed = true;
        rig.click("settings.audio.measure");
        assert!(rig.app().rec.measured.clone().unwrap().unwrap_err().contains("did not open"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_does_not_start_without_an_input_and_a_take_ends_at_its_longest() {
        let (mut rig, input, dir) = rig("guards");
        input.0.borrow_mut().closed = true;
        rig.run("tools.recordAudio", json!({}));
        rig.frames(2);
        let status = rig.app().status.clone();
        assert!(rig.app().take.is_none() && status.contains("did not start") && status.contains("no audio input device"), "{status}");
        rig.run("transport.stop", json!({}));
        assert!(rig.app().session.project.clips.is_empty() && !dir.join("recordings").exists());

        // Half an hour on, the take is kept and says why it ended; nothing more is captured.
        input.0.borrow_mut().closed = false;
        input.0.borrow_mut().heard = click(RATE, 48000, 30000, 0, 1);
        rig.run("tools.recordAudio", json!({}));
        rig.frames(2);
        assert!(rig.app().take.is_some());
        rig.h.state_mut().rec.started -= longest_take_secs(RATE as f32);
        rig.frames(2);
        let (app, starts) = (rig.app(), input.0.borrow().starts);
        assert!(app.take.is_none() && app.session.project.clips.len() == 1 && app.status.contains("93 minutes"), "{}", app.status);
        rig.frames(4);
        assert_eq!(input.0.borrow().starts, starts);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_take_goes_to_disk_as_it_is_captured_so_a_long_one_is_kept_and_a_cancelled_one_leaves_nothing() {
        let (mut rig, input, dir) = rig("long");
        // Thirty-one minutes, past the half hour a take was once held in memory for: at a low rate
        // the test can afford, the output's too, so nothing is resampled. The devices' latency
        // (736 frames at 48 kHz) is 123 frames here.
        const LOW: u32 = 8000;
        let (beat, late, frames) = (4000, 123, 31 * 60 * LOW as usize);
        rig.app().session.with_renderer(|r| r.set_sample_rate(LOW as f32));
        input.0.borrow_mut().heard = click(LOW, frames, beat + late, 0, 1);
        let unfinished = dir.join("recordings").join("Unfinished take 1.wav");
        rig.run("transport.seek", json!({"tick": 96}));
        rig.run("tools.recordAudio", json!({}));
        rig.send("harness.advance", json!({"seconds": 1.0}));
        assert!(rig.app().take.is_some() && unfinished.exists(), "the take is written to disk as it runs");
        rig.h.state_mut().rec.started -= 31.0 * 60.0;
        rig.frames(2);
        assert!(rig.app().take.is_some(), "half an hour is no longer the end of a take");
        rig.run("transport.stop", json!({}));
        let (found, rate, start, _) = landed(&rig);
        let session = &rig.app().session;
        let kept = session.sample(&session.project.channels.last().unwrap().plugin.sample).unwrap().frames();
        assert_eq!((found, rate, start, kept), (vec![Some(beat)], LOW, 96, frames - late), "{}", rig.app().status);
        assert!(!unfinished.exists(), "the unfinished file goes once the take is kept");

        // Cancelled, the take and its file go.
        let clips = rig.app().session.project.clips.len();
        rig.run("tools.recordAudio", json!({}));
        assert!(rig.app().take.is_some() && unfinished.exists());
        rig.run("transport.cancelRecording", json!({}));
        assert!(rig.app().take.is_none() && !unfinished.exists() && rig.app().session.project.clips.len() == clips);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_output_back_at_a_higher_rate_does_not_end_a_long_take() {
        let (mut rig, input, dir) = rig("raised");
        const HIGH: u32 = 192000;
        input.0.borrow_mut().heard = click(RATE, 48000, 30000, 0, 1);
        rig.run("tools.recordAudio", json!({}));
        rig.frames(2);
        // Longer by now than a take begun at the new rate could be.
        rig.h.state_mut().rec.started -= longest_take_secs(HIGH as f32) + 60.0;
        rig.app().session.with_renderer(|r| r.set_sample_rate(HIGH as f32));
        rig.frames(2);
        assert!(rig.app().take.is_some(), "{}", rig.app().status);
        rig.run("transport.stop", json!({}));
        assert_eq!((rig.app().session.project.clips.len(), landed(&rig).1), (1, HIGH), "{}", rig.app().status);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn input_is_not_probed_at_startup_and_settings_polls_async_probes() {
        struct AsyncInput {
            probes: Rc<RefCell<usize>>,
            ready: Rc<RefCell<Option<Option<InputInfo>>>>,
        }

        impl AudioRecorder for AsyncInput {
            fn start(&mut self, _: TakeFile) -> Result<(), String> {
                Err("unused".into())
            }

            fn stop(&mut self) -> Result<TakeFile, String> {
                Err("unused".into())
            }

            fn start_input_probe(&mut self) -> Option<Option<InputInfo>> {
                *self.probes.borrow_mut() += 1;
                None
            }

            fn poll_input(&mut self) -> Option<Option<InputInfo>> {
                self.ready.borrow_mut().take()
            }
        }

        let dir = sandbox("async_input_probe");
        let probes = Rc::new(RefCell::new(0));
        let ready = Rc::new(RefCell::new(None));
        let mut app = LoopcraftApp::new(Session::default());
        app.attach_audio_recorder(Box::new(AsyncInput { probes: probes.clone(), ready: ready.clone() }));

        // Startup with monitoring off and settings closed never probes the capture device.
        app.follow_input();
        assert_eq!((*probes.borrow(), app.rec.input), (0, None));

        // Opening settings starts a non-blocking probe, and the result lands once ready.
        app.session.view.settings = Some(prefs::Tab::Audio);
        app.follow_input();
        assert_eq!((*probes.borrow(), app.rec.input), (1, None));
        let expected = InputInfo { channels: 2, latency: Latency { frames: 0, rate: 48000 } };
        *ready.borrow_mut() = Some(Some(expected));
        app.follow_input();
        assert_eq!((*probes.borrow(), app.rec.input), (1, Some(expected)));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
