//! MIDI input through midir: the ports switched on in the settings window.
//!
//! midir calls back on a thread of its own for every message a port delivers. The callback keeps
//! only what LoopCraft takes (notes, controllers, pressure and sync, with when it arrived), hands
//! it over a channel with the port's name and wakes the window; the app takes them from there on its next frame, so nothing here
//! touches the project or the renderer.

#[cfg(not(target_os = "freebsd"))]
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

use loopcraft_midi::sync::{CLOCKS_PER_QUARTER, SyncMessage};
use loopcraft_ui_egui::midi::MidiEvent;
#[cfg(not(target_os = "freebsd"))]
use loopcraft_ui_egui::midi::MidiInputHost;
#[cfg(not(target_os = "freebsd"))]
use midir::{Ignore, MidiInput, MidiInputConnection};

struct MidiInbox {
    /// Woken when something arrives: the window may be idle.
    wake: craft::host::Wake,
    tx: Sender<(Arc<str>, MidiEvent)>,
    rx: Receiver<(Arc<str>, MidiEvent)>,
}

#[cfg(not(target_os = "freebsd"))]
pub struct MidirIn {
    inbox: MidiInbox,
    /// The open ports; dropping a connection closes it.
    open: BTreeMap<String, MidiInputConnection<()>>,
}

/// A fresh client: midir gives one away with every connection it makes.
#[cfg(not(target_os = "freebsd"))]
fn client() -> Result<MidiInput, String> {
    let mut client = MidiInput::new("LoopCraft").map_err(|e| e.to_string())?;
    // System exclusive and active sensing would only be thrown away again; the clock is followed.
    client.ignore(Ignore::SysexAndActiveSense);
    Ok(client)
}

impl MidiInbox {
    fn new(wake: craft::host::Wake) -> Self {
        let (tx, rx) = mpsc::channel();
        Self { wake, tx, rx }
    }

    /// Build the callback registered with midir. Each port owns its wake throttle and name.
    fn port_callback(&self, port_name: Arc<str>) -> impl FnMut(u64, &[u8], &mut ()) + Send + 'static + use<> {
        let (tx, wake_up) = (self.tx.clone(), self.wake.clone());
        let mut clocks = 0;
        move |micros: u64, message: &[u8], (): &mut ()| {
            let Some(event) = MidiEvent::parse_at(message, micros) else { return };
            // The clock comes 24 times a beat, and from some devices all the time: it wakes
            // the window once a beat, everything else at once.
            let wake = match event {
                MidiEvent::Sync { message: SyncMessage::Clock, .. } => {
                    clocks = (clocks + 1) % CLOCKS_PER_QUARTER;
                    clocks == 0
                }
                _ => true,
            };
            // The receiver is gone once the app is closing: nothing left to do with it.
            if tx.send((port_name.clone(), event)).is_ok() && wake {
                wake_up.wake();
            }
        }
    }

    fn poll(&mut self) -> Vec<(Arc<str>, MidiEvent)> {
        self.rx.try_iter().collect()
    }
}

#[cfg(not(target_os = "freebsd"))]
impl MidirIn {
    pub fn new(wake: craft::host::Wake) -> Self {
        MidirIn { inbox: MidiInbox::new(wake), open: BTreeMap::new() }
    }
}

#[cfg(not(target_os = "freebsd"))]
impl MidiInputHost for MidirIn {
    fn ports(&self) -> Vec<String> {
        client().map(|c| c.ports().iter().filter_map(|port| c.port_name(port).ok()).collect()).unwrap_or_default()
    }

    fn open(&mut self, ports: &BTreeSet<String>) -> Result<(), String> {
        if ports.is_empty() {
            self.open.clear();
            return Ok(());
        }
        let scanner = client().inspect_err(|_| self.open.retain(|name, _| ports.contains(name)))?;
        let mut wanted = BTreeMap::new();
        for port in scanner.ports() {
            if let Ok(name) = scanner.port_name(&port)
                && ports.contains(&name)
            {
                wanted.entry(name).or_insert(port);
            }
        }
        reconcile(&mut self.open, wanted, |name, port| {
            let heard = self.inbox.port_callback(Arc::from(name));
            client()?.connect(&port, "loopcraft-in", heard, ()).map_err(|e| e.to_string())
        })
    }

    fn enable(&mut self, name: &str, wanted: &BTreeSet<String>) -> Result<(), String> {
        let result = self.open(wanted);
        if self.open.contains_key(name) { Ok(()) } else { result.and(Err(format!("{name}: disconnected"))) }
    }

    fn poll(&mut self) -> Vec<(Arc<str>, MidiEvent)> {
        self.inbox.poll()
    }
}

/// Keep live callbacks registered while opening other enabled ports.
#[cfg(not(target_os = "freebsd"))]
fn reconcile<P, C>(open: &mut BTreeMap<String, C>, wanted: BTreeMap<String, P>, mut connect: impl FnMut(&str, P) -> Result<C, String>) -> Result<(), String> {
    open.retain(|name, _| wanted.contains_key(name));
    let mut failed = Vec::new();
    for (name, port) in wanted {
        if let std::collections::btree_map::Entry::Vacant(slot) = open.entry(name) {
            match connect(slot.key(), port) {
                Ok(connection) => {
                    slot.insert(connection);
                }
                Err(e) => failed.push(format!("{}: {e}", slot.key())),
            }
        }
    }
    if failed.is_empty() { Ok(()) } else { Err(failed.join("; ")) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use loopcraft_project::PITCH_BEND;
    use loopcraft_ui_egui::midi::{MidiControl, MidiNote};

    #[cfg(not(target_os = "freebsd"))]
    #[test]
    fn held_notes_survive_enabling_and_reconnecting_another_input() {
        let mut inbox = MidiInbox::new(craft::host::Wake::none());
        let mut open = BTreeMap::new();
        let mut connects = Vec::new();
        let mut connect = |name: &str, ()| {
            connects.push(name.to_owned());
            Ok(inbox.port_callback(Arc::from(name)))
        };
        let keys = BTreeMap::from([("Keys".to_owned(), ())]);
        let both = BTreeMap::from([("Keys".to_owned(), ()), ("Pads".to_owned(), ())]);
        reconcile(&mut open, keys.clone(), &mut connect).unwrap();
        for key in [60, 64] {
            open.get_mut("Keys").unwrap()(0, &[0x90, key, 100], &mut ());
            reconcile(&mut open, both.clone(), &mut connect).unwrap();
            open.get_mut("Keys").unwrap()(10, &[0x80, key, 0], &mut ());
            reconcile(&mut open, keys.clone(), &mut connect).unwrap();
        }
        assert_eq!(connects, ["Keys", "Pads", "Pads"]);
        let notes = [60, 64].into_iter().flat_map(|key| [100, 0].map(|vel| (Arc::from("Keys"), MidiEvent::Note(MidiNote { channel: 0, key, vel }))));
        assert!(inbox.poll().into_iter().eq(notes));
    }

    #[test]
    fn native_port_callback_delivers_channel_voice_events() {
        let mut input = MidiInbox::new(craft::host::Wake::none());
        let keyboard: Arc<str> = Arc::from("Keyboard");
        let pads: Arc<str> = Arc::from("Pads");
        let mut keys_in = input.port_callback(keyboard.clone());
        let mut pads_in = input.port_callback(pads.clone());

        // These are the closures passed to midir, driven with complete port messages instead
        // of opening a platform device. Poll the same queue used by the native host.
        keys_in(100, &[0x92, 60, 100], &mut ());
        pads_in(110, &[0xA5, 42, 64], &mut ());
        keys_in(120, &[0xD2, 32], &mut ());
        keys_in(130, &[0xE2, 0x23, 0x41], &mut ());
        pads_in(140, &[0xC5, 7], &mut ()); // Program changes are not delivered.
        keys_in(150, &[0x82, 60, 55], &mut ());

        assert_eq!(
            input.poll(),
            [
                (keyboard.clone(), MidiEvent::Note(MidiNote { channel: 2, key: 60, vel: 100 })),
                (pads, MidiEvent::Pressure { channel: 5, key: Some(42), value: 64.0 / 127.0 }),
                (keyboard.clone(), MidiEvent::Pressure { channel: 2, key: None, value: 32.0 / 127.0 }),
                (keyboard.clone(), MidiEvent::Control(MidiControl { channel: 2, cc: PITCH_BEND, value: 8355.0 / 16383.0 })),
                (keyboard, MidiEvent::Note(MidiNote { channel: 2, key: 60, vel: 0 })),
            ]
        );
        assert!(input.poll().is_empty());
    }
}
