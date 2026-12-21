//! MIDI input and output: the seams a host with MIDI ports fills in, and the messages LoopCraft
//! takes from a port. Notes, control changes, the pitch wheel and key pressure (aftertouch) are
//! parsed from the MIDI 1.0 channel-voice messages, and the clock, start, continue, stop and song
//! position of a device that leads the time with when they arrived; everything else a keyboard
//! sends (program changes) is ignored.

use std::collections::BTreeSet;
use std::sync::Arc;

use loopcraft_midi::sync::{Cue, SyncMessage};
use loopcraft_project::PITCH_BEND;

/// A key going down or up on a MIDI keyboard, and the MIDI channel it came on (which the
/// performance pads and the rack preview go by: a keyboard plays on any other channel).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MidiNote {
    /// 0..=15.
    pub channel: u8,
    /// 0..=127; C5 is 60.
    pub key: u8,
    /// 1..=127 for a key going down; 0 for one coming up.
    pub vel: u8,
}

impl MidiNote {
    /// One complete message as a port delivers it (status byte first). Anything but a note on or
    /// off, and anything cut short or out of range, is `None`.
    pub fn parse(message: &[u8]) -> Option<MidiNote> {
        match craft_midi::live::ChannelMessage::parse(message)? {
            // A note on at velocity 0 is how many keyboards say note off.
            craft_midi::live::ChannelMessage::NoteOn { channel, key, velocity } => Some(MidiNote { channel, key, vel: velocity }),
            craft_midi::live::ChannelMessage::NoteOff { channel, key, .. } => Some(MidiNote { channel, key, vel: 0 }),
            _ => None,
        }
    }
}

/// A controller that moved: a knob, a slider, a pedal or the pitch wheel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiControl {
    /// The MIDI channel, 0..=15.
    pub channel: u8,
    /// The controller number, 0..=119; [`PITCH_BEND`] for the pitch wheel.
    pub cc: u8,
    /// Where it stands, 0..1.
    pub value: f32,
}

impl MidiControl {
    /// As [`MidiNote::parse`], for a control change or a pitch bend. Controllers 120..=127 are
    /// channel mode messages (all notes off and the like), not controls.
    pub fn parse(message: &[u8]) -> Option<MidiControl> {
        match craft_midi::live::ChannelMessage::parse(message)? {
            craft_midi::live::ChannelMessage::ControlChange { channel, controller, value } if controller < 120 => {
                Some(MidiControl { channel, cc: controller, value: f32::from(value) / 127.0 })
            }
            craft_midi::live::ChannelMessage::PitchBend { channel, value } => Some(MidiControl { channel, cc: PITCH_BEND, value: f32::from(value) / 16383.0 }),
            _ => None,
        }
    }

    /// The pitch wheel's place, -1 (down) to 1 (up), with its middle (8192) at 0; `None` for any
    /// other controller.
    pub fn bend(&self) -> Option<f32> {
        let raw = (self.value * 16383.0).round();
        (self.cc == PITCH_BEND).then(|| (raw - 8192.0) / if raw < 8192.0 { 8192.0 } else { 8191.0 })
    }

    /// Whether the sustain pedal (controller 64) went down; `None` for any other controller.
    pub fn pedal(&self) -> Option<bool> {
        (self.cc == SUSTAIN).then_some(self.value >= 0.5)
    }
}

/// The sustain pedal's controller.
const SUSTAIN: u8 = 64;

/// What LoopCraft takes from a MIDI input port.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MidiEvent {
    Note(MidiNote),
    Control(MidiControl),
    /// How hard a held key (poly pressure), or every held key of the MIDI channel (channel
    /// pressure, `key` `None`), is pressed, 0..1.
    Pressure {
        channel: u8,
        key: Option<u8>,
        value: f32,
    },
    /// What a device that leads the time sent, and when it arrived (microseconds, on the port's
    /// own clock): the tempo is worked out from when its clocks came.
    Sync {
        message: SyncMessage,
        micros: u64,
    },
}

impl MidiEvent {
    /// One complete message as a port delivers it; `None` for everything that is not taken.
    pub fn parse(message: &[u8]) -> Option<MidiEvent> {
        MidiNote::parse(message).map(MidiEvent::Note).or_else(|| MidiControl::parse(message).map(MidiEvent::Control)).or_else(|| pressure(message))
    }

    /// As [`MidiEvent::parse`], with sync messages taken too: they arrived at `micros`.
    pub fn parse_at(message: &[u8], micros: u64) -> Option<MidiEvent> {
        MidiEvent::parse(message).or_else(|| SyncMessage::parse(message).map(|message| MidiEvent::Sync { message, micros }))
    }
}

/// Poly pressure (status, key, pressure) or channel pressure (status, pressure).
fn pressure(message: &[u8]) -> Option<MidiEvent> {
    match craft_midi::live::ChannelMessage::parse(message)? {
        craft_midi::live::ChannelMessage::PolyPressure { channel, key, pressure } => {
            Some(MidiEvent::Pressure { channel, key: Some(key), value: f32::from(pressure) / 127.0 })
        }
        craft_midi::live::ChannelMessage::ChannelPressure { channel, pressure } => {
            Some(MidiEvent::Pressure { channel, key: None, value: f32::from(pressure) / 127.0 })
        }
        _ => None,
    }
}

/// The system's MIDI input ports, supplied by hosts that have them.
pub trait MidiInputHost {
    /// The names of the ports that are connected.
    fn ports(&self) -> Vec<String>;
    /// Keeps the named ports open and closes the rest. A name that is not connected is skipped;
    /// a port that is there but will not open is the error.
    fn open(&mut self, ports: &BTreeSet<String>) -> Result<(), String>;
    /// Opens a newly connected port alongside the other wanted inputs.
    fn enable(&mut self, name: &str, wanted: &BTreeSet<String>) -> Result<(), String> {
        if !self.ports().iter().any(|port| port == name) {
            return Err(format!("{name}: disconnected"));
        }
        self.open(wanted)
    }
    /// What arrived on the open ports since the last call, in order, each with the name of the
    /// port it came in on.
    fn poll(&mut self) -> Vec<(Arc<str>, MidiEvent)>;
}

/// The system's MIDI output ports, supplied by hosts that have them.
pub trait MidiOutputHost {
    /// The names of the ports that are connected.
    fn ports(&self) -> Vec<String>;
    /// Closes what is open, then opens the named port; an empty name leaves the output closed. A
    /// name that is not connected is skipped; a port that is there but will not open is the error.
    fn open(&mut self, port: &str) -> Result<(), String>;
    /// Sends one complete message (status byte first) to the open port now; nothing when none is
    /// open. What the renderer has for the port that no audio callback sent at its frame comes
    /// this way, once a frame (`LoopcraftApp::midi_output`).
    fn send(&mut self, message: &[u8]);
    /// The transport as it is now and what the sync sends, once a frame: the host times the time
    /// code from it on a clock of its own (`loopcraft_midi::sync::Master`), so it goes out evenly
    /// whatever the frame rate. (The clock comes from the renderer, at its frames, with the notes.)
    fn cue(&mut self, cue: Cue);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_notes_are_taken_from_a_port() {
        let note = |channel, key, vel| Some(MidiNote { channel, key, vel });
        assert_eq!(MidiNote::parse(&[0x90, 60, 100]), note(0, 60, 100));
        assert_eq!(MidiNote::parse(&[0x9F, 127, 1]), note(15, 127, 1), "any MIDI channel");
        assert_eq!(MidiNote::parse(&[0x90, 60, 0]), note(0, 60, 0), "velocity 0 is a note off");
        assert_eq!(MidiNote::parse(&[0x83, 60, 64]), note(3, 60, 0), "release velocity is not kept");
        for ignored in
            [&[][..], &[0x90], &[0x90, 60], &[0xB0, 7, 100], &[0xE0, 0, 64], &[0xF8], &[0xF0, 1, 2, 0xF7], &[60, 100, 0], &[0x90, 200, 100], &[0x90, 60, 128]]
        {
            assert_eq!(MidiNote::parse(ignored), None, "{ignored:?}");
        }
    }

    #[test]
    fn controllers_and_the_pitch_wheel_are_taken_with_their_channel() {
        let control = |channel, cc, value| Some(MidiEvent::Control(MidiControl { channel, cc, value }));
        assert_eq!(MidiEvent::parse(&[0xB0, 7, 127]), control(0, 7, 1.0));
        assert_eq!(MidiEvent::parse(&[0xB3, 74, 0]), control(3, 74, 0.0));
        assert_eq!(MidiEvent::parse(&[0xE1, 0x7F, 0x7F]), control(1, PITCH_BEND, 1.0));
        assert_eq!(MidiEvent::parse(&[0xE0, 0, 0]), control(0, PITCH_BEND, 0.0));
        assert_eq!(MidiEvent::parse(&[0x90, 60, 100]), Some(MidiEvent::Note(MidiNote { channel: 0, key: 60, vel: 100 })));
        for ignored in [&[0xB0, 123, 0][..], &[0xB0, 7], &[0xB0, 7, 200], &[0xE0, 200, 0], &[0xC0, 5, 0], &[0xF8]] {
            assert_eq!(MidiEvent::parse(ignored), None, "{ignored:?}");
        }
    }

    #[test]
    fn the_wheel_and_the_pedal_read_as_what_they_do() {
        let control = |message: &[u8]| MidiControl::parse(message).unwrap();
        assert_eq!(control(&[0xE0, 0, 64]).bend(), Some(0.0), "8192 is the middle");
        assert_eq!(control(&[0xE0, 0x7F, 0x7F]).bend(), Some(1.0));
        assert_eq!(control(&[0xE0, 0, 0]).bend(), Some(-1.0));
        assert_eq!(control(&[0xE0, 0, 32]).bend(), Some(-0.5));
        assert_eq!(control(&[0xB0, 64, 0]).bend(), None);
        assert_eq!((control(&[0xB2, 64, 127]).pedal(), control(&[0xB2, 64, 64]).pedal()), (Some(true), Some(true)));
        assert_eq!((control(&[0xB0, 64, 63]).pedal(), control(&[0xB0, 64, 0]).pedal()), (Some(false), Some(false)));
        assert_eq!((control(&[0xB0, 1, 127]).pedal(), control(&[0xE0, 0, 64]).pedal()), (None, None));
    }

    #[test]
    fn key_and_channel_pressure_are_taken() {
        assert_eq!(MidiEvent::parse(&[0xA2, 60, 127]), Some(MidiEvent::Pressure { channel: 2, key: Some(60), value: 1.0 }));
        assert_eq!(MidiEvent::parse(&[0xD0, 0]), Some(MidiEvent::Pressure { channel: 0, key: None, value: 0.0 }), "two bytes");
        assert_eq!(MidiEvent::parse(&[0xD1, 127, 0]), Some(MidiEvent::Pressure { channel: 1, key: None, value: 1.0 }));
        for ignored in [&[0xA0, 60][..], &[0xA0, 200, 1], &[0xA0, 60, 128], &[0xD0], &[0xD0, 128]] {
            assert_eq!(MidiEvent::parse(ignored), None, "{ignored:?}");
        }
    }

    #[test]
    fn sync_messages_are_taken_with_when_they_arrived() {
        assert_eq!(MidiEvent::parse_at(&[0xF8], 7), Some(MidiEvent::Sync { message: SyncMessage::Clock, micros: 7 }));
        assert_eq!(MidiEvent::parse_at(&[0xF2, 4, 0], 9), Some(MidiEvent::Sync { message: SyncMessage::Position(4), micros: 9 }));
        assert_eq!(MidiEvent::parse_at(&[0xB0, 7, 127], 1), MidiEvent::parse(&[0xB0, 7, 127]));
        assert_eq!(MidiEvent::parse_at(&[0xFE], 1), None, "active sensing is not taken");
    }
}
