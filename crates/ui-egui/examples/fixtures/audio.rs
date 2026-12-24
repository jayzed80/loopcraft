//! The audio capture fixture of the snapshot example: shared state behind the audio settings and
//! the recorder, selected by `--audio-fixture <json>`. The step methods attach it through the
//! app's `attach_*` methods, as production attaches on the step.

use std::cell::RefCell;
use std::rc::Rc;

use craft::ui::contract::Role;
use craft::ui::runtime::windows::WindowHost;
use egui_kittest::Harness;
use loopcraft_ui_egui::{AudioRecorder, AudioSettingsHost, InputInfo, Latency, LoopcraftApp, Monitored, TakeFile};
use serde_json::{Value, json};

use super::{settle, step};

/// The one output device the fixture lists; long, so the settings page shows how it is clipped.
const SPEAKERS: &str = "Snapshot studio interface with extended output device name";

/// What the fixture's input holds between its host handle and the step methods.
#[derive(Default)]
struct AudioState {
    /// Whether the recorder is attached (a second attach changes nothing).
    attached: bool,
    /// No input device: `start` fails and `input` says nothing.
    missing: bool,
    /// The take that is open.
    take: Option<TakeFile>,
    /// Frames come from the script independently of the window clock.
    supplied: bool,
    /// The loudest sample heard since `level` was last asked.
    peak: f32,
    monitored: Option<Monitored>,
    monitor_level: f32,
}

/// Capture state shared by the fixture's output and input hosts.
#[derive(Clone)]
pub struct AudioFixture {
    shared: Rc<RefCell<AudioState>>,
}

/// The audio settings host: one output, no inputs, and whatever rate was asked opens at 48 kHz.
struct AudioOutput {
    levels: Option<[f32; 2]>,
    pending: bool,
}

pub fn attach_meter(app: &mut LoopcraftApp, levels: [f32; 2]) {
    app.attach_audio_settings(Box::new(AudioOutput { pending: false, levels: Some(levels) }));
}

impl AudioSettingsHost for AudioOutput {
    fn master_levels(&self) -> Option<[f32; 2]> {
        self.levels
    }

    fn outputs(&self) -> Vec<String> {
        vec![SPEAKERS.into()]
    }

    fn inputs(&self) -> Vec<String> {
        Vec::new()
    }

    fn apply(&mut self, prefs: &loopcraft_engine::prefs::Prefs) -> Result<String, String> {
        if prefs.output_device == "gone" { Err("no such device".into()) } else { Ok(format!("{SPEAKERS}\n48000 Hz, 2 ch")) }
    }

    fn start_apply(&mut self, prefs: &loopcraft_engine::prefs::Prefs) -> Option<Result<String, String>> {
        (!self.pending).then(|| self.apply(prefs))
    }
}

/// The recorder: a take is a file the step methods write the heard samples into.
struct Recorder(Rc<RefCell<AudioState>>);

impl AudioRecorder for Recorder {
    fn start(&mut self, mut file: TakeFile) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        if state.missing {
            return Err("no audio input device".into());
        }
        file.begin(1, 48000);
        state.supplied = false;
        state.take = Some(file);
        Ok(())
    }

    fn stop(&mut self) -> Result<TakeFile, String> {
        self.0.borrow_mut().take.take().ok_or_else(|| "no active snapshot take".to_string())
    }

    fn measurement_ready(&self) -> bool {
        self.0.borrow().supplied
    }

    fn level(&mut self) -> f32 {
        let mut state = self.0.borrow_mut();
        let peak = std::mem::take(&mut state.peak);
        match &state.monitored {
            Some(to) => {
                to.ring.push(state.monitor_level, state.monitor_level);
                peak.max(state.monitor_level)
            }
            None => peak,
        }
    }

    fn monitor(&mut self, to: Option<Monitored>) -> Result<(), String> {
        self.0.borrow_mut().monitored = to;
        Ok(())
    }

    fn input(&mut self) -> Option<InputInfo> {
        (!self.0.borrow().missing).then_some(InputInfo { channels: 1, latency: Latency { frames: 240, rate: 48000 } })
    }
}

/// Check the actual message on the Settings page, including when a measurement is rejected.
fn measurement_label(harness: &Harness<'_, LoopcraftApp>, prefix: &str) -> Option<String> {
    let tree = WindowHost::of(&harness.ctx).access_tree_view(egui::ViewportId::ROOT)?;
    tree.with_role(Role::LABEL).into_iter().filter_map(|node| tree.name_of(node)).find(|text| text.starts_with(prefix)).map(str::to_owned)
}

impl AudioFixture {
    /// The fixture for `spec`, or `None` for a `null` spec.
    pub fn install(spec: &Value) -> Option<Self> {
        if spec.is_null() {
            return None;
        }
        let missing = spec["input"]["missing"].as_bool().unwrap_or(false);
        Some(AudioFixture { shared: Rc::new(RefCell::new(AudioState { missing, ..AudioState::default() })) })
    }

    /// Answers the step method `method` (`harness.attachAudioOutput`, `harness.attachAudioInput`,
    /// …), or `None` when it is not this fixture's.
    pub fn handle(&mut self, harness: &mut Harness<'_, LoopcraftApp>, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let app = harness.state_mut();
        let reply = match method {
            "harness.attachAudioOutput" => {
                app.attach_audio_settings(Box::new(AudioOutput { levels: None, pending: params["pending"].as_bool().unwrap_or(false) }));
                Ok(json!(true))
            }
            "harness.attachAudioInput" => {
                let attached = self.shared.borrow().attached;
                if !attached {
                    if let Some(missing) = params["missing"].as_bool() {
                        self.shared.borrow_mut().missing = missing;
                    }
                    self.shared.borrow_mut().attached = true;
                    app.attach_audio_recorder(Box::new(Recorder(self.shared.clone())));
                }
                Ok(json!(true))
            }
            "harness.audioSamples" => {
                let level = params["level"].as_f64().filter(|v| (-1.0..=1.0).contains(v));
                let frames = params["frames"].as_u64().filter(|n| (1..=48000).contains(n));
                let attached = self.shared.borrow().attached;
                match (attached, level, frames) {
                    (true, Some(level), Some(frames)) => {
                        let mut state = self.shared.borrow_mut();
                        let Some(take) = state.take.as_mut() else { return Some(Err("no active snapshot take".into())) };
                        take.write(&vec![level as f32; frames as usize]);
                        state.peak = state.peak.max(level.abs() as f32);
                        state.supplied = true;
                        Ok(json!(frames))
                    }
                    _ => Err("attach input and supply level -1..1 and frames 1..48000".into()),
                }
            }
            "harness.returnSweep" => {
                let mut state = self.shared.borrow_mut();
                if !state.attached {
                    return Some(Err("attach the snapshot input first".into()));
                }
                let Some(take) = state.take.as_mut() else { return Some(Err("start the measurement first".into())) };
                let mut heard = vec![0.0; 48000];
                for (sample, sweep) in heard.iter_mut().skip(1000).zip(loopcraft_dsp::sweep(48000)) {
                    *sample = sweep * 0.3;
                }
                take.write(&heard);
                state.supplied = true;
                Ok(json!(1000))
            }
            "harness.holdMeasurementAnalysis" => {
                // A job is collected on a later frame. Stop on its first frame even on a fast machine.
                for _ in 0..120 {
                    step(harness);
                    if measurement_label(harness, "Finding the sweep").is_some() {
                        return Some(Ok(json!(true)));
                    }
                }
                Err("measurement analysis did not start".into())
            }
            "harness.awaitSilentMeasurement" => {
                for _ in 0..40 {
                    settle(harness);
                    if let Some(error) = measurement_label(harness, "Nothing heard.") {
                        return Some(Ok(json!(error)));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(2));
                }
                Err("silent measurement did not finish".into())
            }
            "harness.expectMeasurementError" => {
                let Some(expected) = params["message"].as_str().filter(|message| !message.is_empty()) else {
                    return Some(Err("expected a measurement error message".into()));
                };
                let actual = measurement_label(harness, expected);
                if actual.as_deref() == Some(expected) { Ok(json!(actual)) } else { Err(format!("missing measurement error {expected:?}")) }
            }
            "harness.monitorLevel" => {
                let level = params["level"].as_f64().filter(|v| (0.0..=1.0).contains(v));
                let mut state = self.shared.borrow_mut();
                match level {
                    Some(level) if state.monitored.is_some() => {
                        state.monitor_level = level as f32;
                        Ok(json!(level))
                    }
                    _ => Err("enable snapshot input monitoring and supply level 0..1".into()),
                }
            }
            _ => return None,
        };
        Some(reply)
    }
}
