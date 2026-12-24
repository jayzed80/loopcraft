//! The MIDI fixture of the snapshot example: shared state behind the MIDI input and output
//! hosts, selected by `--midi-fixture <json>`. The step methods attach it through the app's
//! `attach_*` methods, as production attaches on the step.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use loopcraft_ui_egui::LoopcraftApp;
use loopcraft_ui_egui::midi::{MidiEvent, MidiInputHost, MidiNote, MidiOutputHost};
use serde_json::{Value, json};

/// The one input port the fixture offers.
const MIDI_PORT: &str = "Snapshot keyboard";

/// The ports the fixture lists, whether the keyboard is open, and the events queued for `poll`.
#[derive(Default)]
struct MidiState {
    ports: Vec<String>,
    open: bool,
    events: Vec<(Arc<str>, MidiEvent)>,
}

/// MIDI port state shared by the fixture's input and output hosts.
#[derive(Clone)]
pub struct MidiFixture {
    shared: Rc<RefCell<MidiState>>,
}

/// The input host over the shared state.
struct MidiPort(Rc<RefCell<MidiState>>);

impl MidiInputHost for MidiPort {
    fn ports(&self) -> Vec<String> {
        self.0.borrow().ports.clone()
    }

    fn open(&mut self, ports: &BTreeSet<String>) -> Result<(), String> {
        let mut state = self.0.borrow_mut();
        state.open = state.ports.iter().any(|name| name == MIDI_PORT) && ports.contains(MIDI_PORT);
        Ok(())
    }

    fn poll(&mut self) -> Vec<(Arc<str>, MidiEvent)> {
        std::mem::take(&mut self.0.borrow_mut().events)
    }
}

/// The output host: one port that takes everything and shows nothing.
struct SynthPort;

impl MidiOutputHost for SynthPort {
    fn ports(&self) -> Vec<String> {
        vec!["Snapshot synth".into()]
    }

    fn open(&mut self, _port: &str) -> Result<(), String> {
        Ok(())
    }

    fn send(&mut self, _message: &[u8]) {}

    // The fixture discards both playback and patch data. Disconnected names are skipped too.
    fn send_to(&mut self, _port: &str, _messages: &[Vec<u8>]) -> Result<(), String> {
        Ok(())
    }

    fn cue(&mut self, _cue: loopcraft_midi::sync::Cue) {}
}

impl MidiFixture {
    /// The fixture for `spec`, or `None` for a `null` spec.
    pub fn install(spec: &Value) -> Option<Self> {
        if spec.is_null() {
            return None;
        }
        Some(MidiFixture { shared: Rc::new(RefCell::new(MidiState::default())) })
    }

    /// Answers the step method `method` (`harness.attachMidiInput`, `harness.attachMidiOutput`),
    /// or `None` when it is not this fixture's.
    pub fn handle(&mut self, app: &mut LoopcraftApp, method: &str, params: &Value) -> Option<Result<Value, String>> {
        let reply = match method {
            "harness.attachMidiInput" => {
                self.shared.borrow_mut().ports = vec![MIDI_PORT.into()];
                app.attach_midi_input(Box::new(MidiPort(self.shared.clone())));
                Ok(json!(MIDI_PORT))
            }
            "harness.setMidiPorts" => match serde_json::from_value::<Vec<String>>(params["ports"].clone()) {
                Ok(ports) => {
                    self.shared.borrow_mut().ports = ports;
                    Ok(json!(true))
                }
                Err(error) => Err(error.to_string()),
            },
            "harness.midiNote" => match serde_json::from_value::<[u8; 2]>(params["note"].clone()) {
                Ok([key, velocity]) => {
                    let channel = params.get("channel").map_or(Some(1), |value| value.as_u64());
                    let open = self.shared.borrow().open;
                    match channel {
                        Some(channel @ 1..=16) if key <= 127 && velocity <= 127 && open => {
                            let note = MidiNote { channel: (channel - 1) as u8, key, vel: velocity };
                            self.shared.borrow_mut().events.push((MIDI_PORT.into(), MidiEvent::Note(note)));
                            Ok(json!([key, velocity]))
                        }
                        _ => Err("open the snapshot MIDI input and use channel 1–16 and 7-bit note data".into()),
                    }
                }
                Err(_) => Err("note requires [key, velocity]".into()),
            },
            "harness.attachMidiOutput" => {
                app.attach_midi_output(Box::new(SynthPort));
                Ok(json!("Snapshot synth"))
            }
            _ => return None,
        };
        Some(reply)
    }
}
