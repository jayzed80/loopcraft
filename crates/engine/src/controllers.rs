//! Controllers: the last tweaked parameter, MIDI remote control (hardware controllers linked to
//! parameters), the switches for MIDI output and sync, and the transport following an external
//! MIDI clock.
//!
//! [`tweaked`] runs after every command and recognises the ones that set a parameter (volume, pan
//! and pitch of channels, their note settings, volume, pan and sends of mixer tracks, plugin
//! parameters, effect mix and switch, the tempo, a control of the control surface), so no control has to report what it changed. A link ([`ControllerLink`]) is project data: its target is one of
//! the project's channels or mixer tracks. The switches belong to the machine and are kept with
//! the preferences.
//!
//! A frontend sends what its MIDI inputs deliver through `controller.input`. A value lands on its
//! target through [`loopcraft_project::Project::apply_automation`], the one place that maps 0–1
//! onto a target's own range (automation clips go the same way). Controller moves, and links
//! learned from one, are not undo steps: a hardware knob has no "before" to go back to, and a
//! sweep would bury the history. Undoing an earlier step takes the moves made since with it.
//!
//! What another device's clock says arrives as `controller.clock`: its start, continue, stop and
//! song position move the transport, and the tempo the frontend works out from its clocks
//! (`loopcraft_midi::sync::Follower`) becomes the project's, neither of them undo steps.

use std::collections::VecDeque;

use loopcraft_audio::{LeadIn, Renderer};
use loopcraft_midi::sync::{MAX_POSITION, Rate};
use loopcraft_project::{ChannelSettings, ControllerLink, PITCH_BEND, Project, STEP, Setting, TEMPO_RANGE, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, automation_add, cmd, describe, flag, index, missing, need, no_history, num, param_index, parse_target, text, toggle};
use crate::{Error, Result, Session};

const ON: &str = "on? (toggles when omitted)";
const OPEN: &str = "open? (toggles when omitted)";
/// Most links a project keeps, and most parameters that wait for a controller.
pub use loopcraft_project::MAX_LINKS;

/// Most outgoing MIDI messages kept in `midi_outbox` between frontend frames (or in headless
/// sessions where no frontend drains it).
const MAX_MIDI_OUTBOX: usize = 256;

pub const COMMANDS: &[Command] = &[
    cmd("tools.lastTweaked", "Last tweaked", "Tools/Last tweaked", "", "", |s, _| Ok(json!(s.controllers.last_tweaked))),
    cmd("automation.addForLastTweaked", "Automation for last tweaked parameter", "Add/Automation for last tweaked parameter", "", "", |s, _| {
        let target = last_tweaked(s)?;
        automation_add(s, &json!({"target": target, "place": true}))
    }),
    cmd("options.midiRemote", "Enable MIDI remote control", "Options/Enable MIDI remote control", "", ON, |s, p| switch(s, p, |c| &mut c.switches.midi_remote)),
    cmd("options.midiOutput", "Enable MIDI output", "Options/Enable MIDI output", "", ON, |s, p| switch(s, p, |c| &mut c.switches.midi_output)),
    cmd("options.midiSync", "Enable MIDI master sync", "Options/Enable MIDI master sync", "", ON, |s, p| switch(s, p, |c| &mut c.switches.midi_sync)),
    cmd("options.midiClockIn", "Follow external MIDI clock", "Options/Follow external MIDI clock", "", ON, |s, p| {
        switch(s, p, |c| &mut c.switches.midi_clock_in)
    }),
    cmd(
        "options.midiTimecode",
        "Send MIDI time code",
        "Options/Send MIDI time code",
        "",
        "on? (toggles when omitted), fps? (24|25|30 frames a second, non-drop; switches it on)",
        timecode,
    ),
    cmd("options.multilink", "Multilink to controllers", "Options/Multilink to controllers", "", ON, multilink),
    cmd("view.remoteControl", "Remote control", "View/Remote control", "", OPEN, |s, p| toggle(s, p, |v| &mut v.remote_control)),
    cmd("view.touchController", "Touch controller", "View/Touch controller", "", OPEN, |s, p| toggle(s, p, |v| &mut v.touch_controller)),
    cmd(
        "controller.learn",
        "Link to controller",
        "",
        "",
        "target? (as automation.add takes it; the last tweaked parameter when omitted), cancel? (nothing waits any more)",
        learn,
    ),
    cmd(
        "controller.link",
        "Link a controller",
        "",
        "",
        "target (as automation.add takes it), cc (0–127; 128 is the pitch wheel), channel? (MIDI channel 0–15)",
        link,
    ),
    cmd("controller.unlink", "Remove controller link", "", "", "link (its place in the project's controllers)", unlink),
    no_history(cmd("controller.input", "Controller moved", "", "", "cc (0–127; 128 is the pitch wheel), value (0–1), channel? (MIDI channel 0–15)", input)),
    no_history(cmd(
        "controller.clock",
        "External clock",
        "",
        "",
        "message (start|continue|stop|position|tempo), sixteenths (with position: from the start of the song), bpm (with tempo)",
        clock,
    )),
    no_history(cmd(
        "midi.programChange",
        "MIDI program change",
        "",
        "",
        "program (0–127), channel? (MIDI channel 0–15, default 0), bank_msb? (0–127), bank_lsb? (0–127)",
        program_change,
    )),
];

/// The Options-menu switches that are remembered between runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Switches {
    /// Linked controllers move their parameters.
    pub midi_remote: bool,
    /// The notes that play are also sent to the MIDI output port.
    pub midi_output: bool,
    /// MIDI clock, start, continue, stop and song position follow the transport on the MIDI output port.
    pub midi_sync: bool,
    /// The transport follows the clock, start, continue, stop and song position of the MIDI inputs.
    pub midi_clock_in: bool,
    /// MIDI time code follows the transport on the MIDI output port, at `timecode_fps`.
    pub midi_timecode: bool,
    /// 24, 25 or 30 frames a second.
    pub timecode_fps: u8,
}

impl Default for Switches {
    fn default() -> Self {
        Switches { midi_remote: false, midi_output: false, midi_sync: false, midi_clock_in: false, midi_timecode: false, timecode_fps: Rate::default().fps() }
    }
}

/// A parameter and what to call it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tweak {
    pub target: Target,
    pub label: String,
}

/// The controller state of a session; `controllers` in `engine.inspect`. The links themselves
/// are in the project.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Controllers {
    #[serde(flatten)]
    pub switches: Switches,
    /// Every parameter that is tweaked waits for a controller.
    pub multilink: bool,
    pub last_tweaked: Option<Tweak>,
    /// The parameters waiting for a controller: the first to wait is the first linked.
    pub learning: VecDeque<Target>,
    /// The controller the last link was learned from. What more it sends moves that link; it
    /// does not take the next parameter in line.
    #[serde(skip)]
    learned: Option<(u8, u8)>,
    /// The Peak Controller (mixer track, slot) that waits to be linked: the next parameter that
    /// is tweaked is what it drives (`mixer.linkEffect`).
    pub linking: Option<(usize, usize)>,
    /// The tempo last heard from an external clock, once one has been followed.
    pub clock_in: Option<f32>,
    /// Outgoing MIDI messages queued by commands (such as `midi.programChange`) for the frontend
    /// to send on the next frame when MIDI output is enabled.
    #[serde(skip)]
    midi_outbox: VecDeque<Vec<u8>>,
}

impl Controllers {
    /// As [`Session::checked`]: whether the switch the command `id` toggles is on.
    pub fn checked(&self, id: &str) -> Option<bool> {
        Some(match id {
            "options.midiRemote" => self.switches.midi_remote,
            "options.midiOutput" => self.switches.midi_output,
            "options.midiSync" => self.switches.midi_sync,
            "options.midiClockIn" => self.switches.midi_clock_in,
            "options.midiTimecode" => self.switches.midi_timecode,
            "options.multilink" => self.multilink,
            _ => return None,
        })
    }

    /// What a move of the controller `source` (MIDI channel, controller number) learns, as
    /// `controller.input` takes it: the first parameter waiting, unless it is the controller the
    /// last link was learned from. `None` when nothing is learned, or when the parameter has left
    /// the project since (it is still taken from the queue).
    pub fn learn(&mut self, project: &Project, source: (u8, u8)) -> Option<ControllerLink> {
        if self.learned == Some(source) {
            return None;
        }
        let target = self.learning.pop_front()?;
        self.learned = Some(source);
        project.automation_scale(&target).is_some().then_some(ControllerLink { channel: source.0, cc: source.1, target })
    }

    /// Another project: what was tweaked and what waited were the old one's.
    pub(crate) fn forget(&mut self) {
        (self.last_tweaked, self.learned, self.linking) = (None, None, None);
        self.learning.clear();
    }

    /// Takes any outgoing MIDI messages queued by commands since the last frame.
    pub fn take_midi_out(&mut self) -> Vec<Vec<u8>> {
        self.midi_outbox.drain(..).collect()
    }

    fn wait_for(&mut self, target: Target) {
        if !self.learning.contains(&target) && self.learning.len() < MAX_LINKS {
            self.learning.push_back(target);
        }
    }
}

/// What a controller is called: `CC 74 (ch 1)`, channels counted from 1 as hardware prints them.
pub fn source_name(link: &ControllerLink) -> String {
    let channel = u16::from(link.channel) + 1;
    if link.cc == PITCH_BEND { format!("Pitch wheel (ch {channel})") } else { format!("CC {} (ch {channel})", link.cc) }
}

/// What a target is called, or that the project no longer has it.
pub fn target_name(s: &Session, target: &Target) -> String {
    describe(s, target).map_or_else(|_| "(gone)".to_string(), |described| described.0)
}

/// The parameter that the command `id` with `p` sets, when it is one a curve or a controller can drive.
pub(crate) fn target_of(s: &Session, id: &str, p: &Value) -> Option<Target> {
    let set = |key: &str| num(p, key).is_some();
    let channel = || s.project.channels.get(index(p, "channel", s.channel).ok()?);
    let insert = || index(p, "insert", s.insert).ok();
    Some(match id {
        "transport.tempo" => Target::Tempo,
        "surface.move" => s.project.surface.get(index(p, "control", usize::MAX).ok()?)?.target.clone()?,
        "channel.set" if set("volume") => Target::ChannelVolume { channel: channel()?.id },
        "channel.set" if set("pan") => Target::ChannelPan { channel: channel()?.id },
        "channel.set" if set("pitch") => Target::ChannelPitch { channel: channel()?.id },
        // The first of the settings it sets that is an amount.
        "channel.settings" => {
            let amount = |(i, field): (usize, &Setting)| (!field.whole && set(field.desc.id)).then_some(i);
            Target::ChannelSetting { channel: channel()?.id, setting: ChannelSettings::FIELDS.iter().enumerate().find_map(amount)? }
        }
        "mixer.send" => {
            let (insert, to) = (insert()?, num(p, "to")? as usize);
            s.project.mixer.get(insert)?.sends.iter().find(|send| send.to == to).map(|_| Target::SendLevel { insert, to })?
        }
        "channel.param" => {
            let channel = channel()?;
            Target::ChannelParam { channel: channel.id, param: param_index(channel.plugin.kind, p)? }
        }
        "mixer.set" if set("volume") => Target::InsertVolume { insert: insert()? },
        "mixer.set" if set("pan") => Target::InsertPan { insert: insert()? },
        "mixer.effect" => {
            let (insert, slot) = (insert()?, num(p, "slot")? as usize);
            match s.project.mixer.get(insert)?.effects.get(slot)? {
                fx if p.get("param").is_some() => Target::EffectParam { insert, slot, param: param_index(fx.plugin.kind, p)? },
                _ if set("mix") => Target::EffectMix { insert, slot },
                // Its switch: what a button of the control surface switches.
                _ if flag(p, "enabled").is_some() => Target::EffectEnabled { insert, slot },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// Follows the command that just ran: a parameter it set is the last tweaked one, and with
/// multilink on it waits for a controller.
pub(crate) fn tweaked(s: &mut Session, id: &str, p: &Value) {
    let Some(target) = target_of(s, id, p) else { return };
    let Ok((label, _)) = describe(s, &target) else { return };
    if s.controllers.multilink {
        s.controllers.wait_for(target.clone());
    }
    s.controllers.last_tweaked = Some(Tweak { target: target.clone(), label });
    // A Peak Controller that waits takes it, unless it is a knob of its own or nothing it can drive.
    let own = |at: (usize, usize)| matches!(target, Target::EffectMix { insert, slot } | Target::EffectEnabled { insert, slot } | Target::EffectParam { insert, slot, .. } if (insert, slot) == at);
    if let Some((insert, slot)) = s.controllers.linking.filter(|at| !own(*at) && s.project.can_link(&target)) {
        s.controllers.linking = None;
        // Its own command: an undo step, and at the renderer. What waited may be gone by now: then nothing is linked.
        let _gone = s.execute("mixer.linkEffect", &json!({"insert": insert, "slot": slot, "target": target}));
    }
}

pub(crate) fn last_tweaked(s: &Session) -> Result<Target> {
    s.controllers.last_tweaked.as_ref().map(|tweak| tweak.target.clone()).ok_or_else(|| Error::NotFound("no parameter has been tweaked yet".into()))
}

fn switch(s: &mut Session, p: &Value, pick: fn(&mut Controllers) -> &mut bool) -> Result<Value> {
    let on = pick(&mut s.controllers);
    *on = flag(p, "on").unwrap_or(!*on);
    Ok(json!({"on": *on}))
}

/// As [`switch`]; a frame rate given switches it on at that rate.
fn timecode(s: &mut Session, p: &Value) -> Result<Value> {
    let fps = match num(p, "fps") {
        Some(fps) if [24.0, 25.0, 30.0].contains(&fps) => Some(fps as u8),
        Some(fps) => return Err(Error::BadParam(format!("fps {fps} is not 24, 25 or 30"))),
        None => None,
    };
    let switches = &mut s.controllers.switches;
    switches.timecode_fps = fps.unwrap_or(switches.timecode_fps);
    switches.midi_timecode = flag(p, "on").unwrap_or(fps.is_some() || !switches.midi_timecode);
    Ok(json!({"on": switches.midi_timecode, "fps": switches.timecode_fps}))
}

/// What an external clock said, with Follow external MIDI clock on. Start plays from the start,
/// continue from where the song is, stop pauses it there (the device that leads may continue).
fn clock(s: &mut Session, p: &Value) -> Result<Value> {
    if !s.controllers.switches.midi_clock_in {
        return Ok(json!({"ignored": true}));
    }
    let mode = s.play_mode();
    // No count-in: the device that leads is already playing.
    let play = |r: &mut Renderer| {
        if !r.playing {
            r.mode = mode;
            let lead = std::mem::replace(&mut r.lead_in, LeadIn::None);
            r.play();
            r.lead_in = lead;
        }
    };
    match text(p, "message") {
        Some("start") => s.with_renderer(|r| {
            r.seek(0.0);
            play(r);
        }),
        Some("continue") => s.with_renderer(play),
        Some("stop") => s.with_renderer(Renderer::pause),
        Some("position") => {
            let tick = need(p, "sixteenths")?.clamp(0.0, f64::from(MAX_POSITION)).floor() * f64::from(STEP);
            s.with_renderer(|r| r.seek(tick));
        }
        Some("tempo") => {
            let bpm = (need(p, "bpm")? as f32).clamp(TEMPO_RANGE.0, TEMPO_RANGE.1);
            s.controllers.clock_in = Some(bpm);
            if s.project.tempo != bpm {
                s.edit().tempo = bpm;
                // Not an undo step, as a controller's move is not, but still a change worth saving.
                s.dirty = true;
            }
        }
        Some(m) => return Err(Error::BadParam(format!("message '{m}' is not start, continue, stop, position or tempo"))),
        None => return Err(Error::BadParam("'message' (start|continue|stop|position|tempo) is required".into())),
    }
    Ok(json!({"followed": true}))
}

fn midi_byte(p: &Value, key: &str, max: u8) -> Result<Option<u8>> {
    match num(p, key) {
        None => Ok(None),
        Some(v) if v.is_finite() && v.fract() == 0.0 && (0.0..=f64::from(max)).contains(&v) => Ok(Some(v as u8)),
        Some(v) => Err(Error::BadParam(format!("{key} {v} must be an integer in 0..={max}"))),
    }
}

/// Queues a MIDI Program Change (with optional Bank Select MSB/LSB) for the hardware output port.
fn program_change(s: &mut Session, p: &Value) -> Result<Value> {
    let program = midi_byte(p, "program", 127)?.ok_or_else(|| Error::BadParam("'program' (0–127) is required".into()))?;
    let channel = midi_byte(p, "channel", 15)?.unwrap_or(0);
    let bank_msb = midi_byte(p, "bank_msb", 127)?;
    let bank_lsb = midi_byte(p, "bank_lsb", 127)?;
    if !s.controllers.switches.midi_output {
        return Err(Error::BadParam("MIDI output is disabled (enable options.midiOutput first)".into()));
    }
    let mut sent = Vec::with_capacity(3);
    if let Some(msb) = bank_msb {
        sent.push(vec![0xB0 | channel, 0, msb]);
    }
    if let Some(lsb) = bank_lsb {
        sent.push(vec![0xB0 | channel, 32, lsb]);
    }
    sent.push(vec![0xC0 | channel, program]);
    for message in &sent {
        if s.controllers.midi_outbox.len() >= MAX_MIDI_OUTBOX {
            s.controllers.midi_outbox.pop_front();
        }
        s.controllers.midi_outbox.push_back(message.clone());
    }
    Ok(json!({"channel": channel, "program": program, "bank_msb": bank_msb, "bank_lsb": bank_lsb, "sent": sent}))
}

fn multilink(s: &mut Session, p: &Value) -> Result<Value> {
    let out = switch(s, p, |c| &mut c.multilink)?;
    let c = &mut s.controllers;
    if c.multilink {
        // Linking is pointless unheard.
        c.switches.midi_remote = true;
    } else {
        // What still waited was only waiting because of the switch.
        c.learning.clear();
    }
    Ok(out)
}

/// The target a command names, checked against the project. A MIDI controller does not drive an
/// installed plugin's parameter: its moves are written into the project, which keeps no value
/// for one ([`loopcraft_project::Project::plugin_param`]).
fn target(s: &Session, p: &Value) -> Result<(Target, String)> {
    let target = parse_target(p)?;
    if matches!(target, Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. }) {
        return Err(Error::BadParam(
            "a MIDI controller cannot drive an installed plugin's parameter: use an automation clip, or a Peak or Envelope Controller".into(),
        ));
    }
    let label = describe(s, &target)?.0;
    Ok((target, label))
}

/// The controller a command names: (MIDI channel, controller number).
fn source(p: &Value) -> Result<(u8, u8)> {
    let (cc, channel) = (need(p, "cc")?, num(p, "channel").unwrap_or(0.0));
    if !(0.0..=f64::from(PITCH_BEND)).contains(&cc) || !(0.0..=15.0).contains(&channel) {
        return Err(Error::BadParam(format!("'cc' is 0–{PITCH_BEND} and 'channel' 0–15")));
    }
    Ok((channel as u8, cc as u8))
}

fn learn(s: &mut Session, p: &Value) -> Result<Value> {
    if flag(p, "cancel") == Some(true) {
        s.controllers.learning.clear();
        return Ok(json!({"waiting": 0}));
    }
    let (target, label) = if p.get("target").is_some() { target(s, p)? } else { target(s, &json!({"target": last_tweaked(s)?}))? };
    let c = &mut s.controllers;
    // Asked for by name: the next controller is the one, even the one that was just linked.
    (c.switches.midi_remote, c.learned) = (true, None);
    c.wait_for(target);
    Ok(json!({"waiting": c.learning.len(), "label": label}))
}

fn connect(s: &mut Session, link: ControllerLink) -> Result<usize> {
    relink(&mut s.edit().controllers, link)
}

/// One parameter per controller and one controller per parameter: a new link replaces both.
pub fn relink(links: &mut Vec<ControllerLink>, link: ControllerLink) -> Result<usize> {
    links.retain(|l| (l.channel, l.cc) != (link.channel, link.cc) && l.target != link.target);
    if links.len() >= MAX_LINKS {
        return Err(Error::BadParam(format!("a project holds at most {MAX_LINKS} controller links")));
    }
    links.push(link);
    Ok(links.len() - 1)
}

fn link(s: &mut Session, p: &Value) -> Result<Value> {
    let ((target, label), (channel, cc)) = (target(s, p)?, source(p)?);
    Ok(json!({"link": connect(s, ControllerLink { channel, cc, target })?, "label": label}))
}

fn unlink(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "link")? as usize;
    let links = &mut s.edit().controllers;
    if i >= links.len() {
        return Err(missing("controller link", i));
    }
    links.remove(i);
    Ok(Value::Null)
}

fn input(s: &mut Session, p: &Value) -> Result<Value> {
    let ((channel, cc), value) = (source(p)?, need(p, "value")? as f32);
    if !s.controllers.switches.midi_remote {
        return Ok(json!({"ignored": true}));
    }
    if let Some(link) = s.controllers.learn(&s.project, (channel, cc)) {
        connect(s, link)?;
    }
    let Some(target) = s.project.controllers.iter().find(|l| (l.channel, l.cc) == (channel, cc)).map(|l| l.target.clone()) else {
        return Ok(json!({"linked": false}));
    };
    s.edit().apply_automation(&target, value);
    // Not an undo step (see the module notes), but still a change worth saving.
    s.dirty = true;
    Ok(json!({"linked": true, "target": target}))
}

#[cfg(test)]
mod tests {
    use loopcraft_project::{PluginKind, drum};

    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    fn label(s: &Session) -> Option<&str> {
        s.controllers.last_tweaked.as_ref().map(|tweak| tweak.label.as_str())
    }

    #[test]
    fn the_last_tweaked_parameter_is_remembered_and_automated() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "tools.lastTweaked", json!({})), Value::Null);
        assert!(s.execute("automation.addForLastTweaked", &json!({})).is_err(), "nothing tweaked yet");

        // Renaming, selecting and muting are not tweaks; volume, pan, parameters and the tempo are.
        run(&mut s, "channel.set", json!({"channel": 1, "name": "Clap!", "muted": true}));
        run(&mut s, "channel.select", json!({"channel": 2}));
        assert_eq!(label(&s), None);
        for (id, p, named, target) in [
            ("channel.set", json!({"channel": 1, "volume": 0.5}), "Clap! volume", json!({"type": "channel-volume", "channel": 2})),
            ("channel.set", json!({"pan": -0.5}), "Hat pan", json!({"type": "channel-pan", "channel": 3})),
            (
                "channel.param",
                json!({"channel": 0, "param": "decay", "value": 0.3}),
                "Kick Decay",
                json!({"type": "channel-param", "channel": 1, "param": drum::DECAY}),
            ),
            ("mixer.set", json!({"insert": 0, "volume": 0.5}), "Master volume", json!({"type": "insert-volume", "insert": 0})),
            ("mixer.set", json!({"insert": 3, "pan": 1}), "Insert 3 pan", json!({"type": "insert-pan", "insert": 3})),
            ("transport.tempo", json!({"bpm": 100}), "Tempo", json!({"type": "tempo"})),
        ] {
            run(&mut s, id, p);
            assert_eq!(label(&s), Some(named));
            assert_eq!(run(&mut s, "tools.lastTweaked", json!({})), json!({"target": target, "label": named}));
        }
        assert_eq!(PluginKind::DrumSynth.params()[drum::DECAY].name, "Decay");
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "reverb"}));
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "enabled": false}));
        assert_eq!(label(&s), Some("Reverb on/off"), "an effect's switch is a parameter too");
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "mix": 0.5}));
        assert_eq!(label(&s), Some("Reverb mix"));
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "param": "wet", "value": 0.5}));
        assert_eq!(s.inspect()["controllers"]["last_tweaked"]["target"]["type"], "effect-param");

        // A failed command tweaked nothing.
        assert!(s.execute("channel.set", &json!({"channel": 99, "volume": 1})).is_err());
        assert!(label(&s).is_some_and(|l| l.starts_with("Reverb")));

        // The clip is made and placed as automation.add does it, in one undo step.
        run(&mut s, "transport.tempo", json!({"bpm": 266}));
        let out = run(&mut s, "automation.addForLastTweaked", json!({}));
        let clip = &s.project.automation[out["automation"].as_u64().unwrap() as usize];
        assert_eq!((clip.name.as_str(), &clip.target, clip.points[0].value), ("Tempo", &Target::Tempo, 0.5));
        assert_eq!(s.project.clips.len(), 1);
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.automation.is_empty() && s.project.clips.is_empty());

        // A new project has nothing tweaked.
        run(&mut s, "file.new", json!({}));
        assert_eq!(label(&s), None);
    }

    #[test]
    fn a_controller_is_learned_moves_its_parameter_and_is_ignored_when_remote_control_is_off() {
        let mut s = Session::default();
        let cc = |s: &mut Session, cc: u8, value: f32| run(s, "controller.input", json!({"cc": cc, "value": value}));
        let volume = |s: &Session, channel: usize| s.project.channels[channel].volume;

        // Off, and nothing linked: controllers do nothing.
        assert_eq!(cc(&mut s, 7, 1.0), json!({"ignored": true}));
        run(&mut s, "options.midiRemote", json!({}));
        assert_eq!(cc(&mut s, 7, 1.0), json!({"linked": false}));
        assert!(s.revision == 0 && !s.dirty);

        // Learning links the next controller that moves, and the parameter follows it across its range.
        let kick = json!({"type": "channel-volume", "channel": 1});
        assert_eq!(run(&mut s, "controller.learn", json!({"target": kick})), json!({"waiting": 1, "label": "Kick volume"}));
        cc(&mut s, 7, 0.25);
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 1 } }]);
        assert!(volume(&s, 0) == 0.25 && s.controllers.learning.is_empty() && s.dirty);
        run(&mut s, "controller.link", json!({"target": {"type": "channel-param", "channel": 1, "param": drum::DECAY}, "cc": 74, "channel": 2}));
        run(&mut s, "controller.input", json!({"cc": 74, "channel": 2, "value": 1}));
        assert_eq!(s.project.channels[0].plugin.get(drum::DECAY), PluginKind::DrumSynth.params()[drum::DECAY].max);
        run(&mut s, "controller.link", json!({"target": {"type": "tempo"}, "cc": 128}));
        cc(&mut s, 128, 0.5);
        assert_eq!(s.project.tempo, 266.0, "the pitch wheel is a controller too");

        // Moves are not undo steps: what can be undone is the link that was made by hand.
        let steps = s.history().0.len();
        cc(&mut s, 7, 1.0);
        cc(&mut s, 7, 0.5);
        assert_eq!((volume(&s, 0), s.history().0.len()), (0.5, steps));

        // Switched off, a linked controller is ignored; the link stays.
        run(&mut s, "options.midiRemote", json!({"on": false}));
        cc(&mut s, 7, 1.0);
        assert_eq!((volume(&s, 0), s.project.controllers.len()), (0.5, 3));

        // Asking to learn switches remote control back on; without a target it is the last tweaked parameter.
        run(&mut s, "channel.set", json!({"channel": 1, "volume": 0.1}));
        run(&mut s, "controller.learn", json!({}));
        cc(&mut s, 7, 0.75);
        assert_eq!((volume(&s, 0), volume(&s, 1)), (0.5, 0.75), "controller 7 went over to the clap");
        assert_eq!(s.project.controllers.len(), 3, "and its old link is gone");

        // Links are project data: they are saved, removed by place, and bad input is an error.
        let saved: loopcraft_project::Project = serde_json::from_str(&serde_json::to_string(&*s.project).unwrap()).unwrap();
        assert_eq!(saved.controllers, s.project.controllers);
        run(&mut s, "controller.unlink", json!({"link": 0}));
        assert_eq!(s.project.controllers.len(), 2);
        for (id, bad) in [
            ("controller.unlink", json!({"link": 9})),
            ("controller.link", json!({"target": {"type": "channel-volume", "channel": 99}, "cc": 1})),
            ("controller.link", json!({"target": {"type": "tempo"}, "cc": 129})),
            ("controller.input", json!({"cc": 1, "channel": 16, "value": 0})),
            ("controller.learn", json!({"target": "volume"})),
        ] {
            assert!(s.execute(id, &bad).is_err(), "{id} {bad}");
        }
        assert_eq!(s.project.controllers.len(), 2);
    }

    #[test]
    fn multilink_links_what_is_tweaked_to_the_controllers_that_move_next_in_order() {
        let mut s = Session::default();
        run(&mut s, "options.multilink", json!({}));
        assert!(s.controllers.checked("options.multilink") == Some(true) && s.controllers.switches.midi_remote);
        run(&mut s, "channel.set", json!({"channel": 0, "volume": 0.3, "drag": "a"}));
        run(&mut s, "channel.set", json!({"channel": 0, "volume": 0.4, "drag": "a"}));
        run(&mut s, "mixer.set", json!({"insert": 2, "pan": 0.0}));
        assert_eq!(s.inspect()["controllers"]["learning"].as_array().map(Vec::len), Some(2), "a drag waits once");

        // A knob sends many messages: the ones after the first move its link, they take no second parameter.
        for value in [0.1, 0.2, 1.0] {
            run(&mut s, "controller.input", json!({"cc": 20, "value": value}));
        }
        assert_eq!((s.project.channels[0].volume, s.controllers.learning.len()), (1.0, 1));
        run(&mut s, "controller.input", json!({"cc": 21, "value": 1.0}));
        assert_eq!(s.project.mixer[2].pan, 1.0);
        let linked: Vec<_> = s.project.controllers.iter().map(|l| (l.cc, source_name(l), target_name(&s, &l.target))).collect();
        assert_eq!(linked, [(20, "CC 20 (ch 1)".into(), "Kick volume".into()), (21, "CC 21 (ch 1)".into(), "Insert 2 pan".into())]);

        // Switching it off lets go of what still waited; a target that is gone says so.
        run(&mut s, "transport.tempo", json!({"bpm": 90}));
        run(&mut s, "options.multilink", json!({}));
        assert!(s.controllers.learning.is_empty());
        run(&mut s, "channel.remove", json!({"channel": 0}));
        assert_eq!(target_name(&s, &Target::ChannelVolume { channel: 1 }), "(gone)");
        run(&mut s, "controller.input", json!({"cc": 20, "value": 0.0}));
    }

    #[test]
    fn an_external_clock_moves_the_transport_and_sets_the_tempo() {
        let mut s = Session::default();
        let transport = |s: &Session| s.with_renderer(|r| (r.playing, r.pos_ticks()));
        // Switched off, what the clock says is not followed.
        assert_eq!(run(&mut s, "controller.clock", json!({"message": "start"})), json!({"ignored": true}));
        assert!(!transport(&s).0);

        assert_eq!(run(&mut s, "options.midiClockIn", json!({})), json!({"on": true}));
        assert_eq!(s.controllers.checked("options.midiClockIn"), Some(true), "the menu ticks it");
        // A song position is in sixteenths; start plays from the start, with no count-in even
        // when recording would count in.
        run(&mut s, "options.precount", json!({}));
        run(&mut s, "transport.record", json!({}));
        run(&mut s, "controller.clock", json!({"message": "position", "sixteenths": 8}));
        assert_eq!(transport(&s), (false, 192.0));
        run(&mut s, "controller.clock", json!({"message": "start"}));
        assert_eq!(transport(&s), (true, 0.0));
        assert_eq!(s.with_renderer(|r| (r.leading(), r.lead_in)), (LeadIn::None, LeadIn::Count), "the count-in stays for Play");
        // Stop pauses where the song is, and continue goes on from there.
        s.with_renderer(|r| r.seek(100.0));
        run(&mut s, "controller.clock", json!({"message": "stop"}));
        assert_eq!(transport(&s), (false, 100.0));
        run(&mut s, "controller.clock", json!({"message": "continue"}));
        assert_eq!(transport(&s), (true, 100.0));

        // The tempo it was heard at is the project's, shown in inspect, and no undo step.
        run(&mut s, "controller.clock", json!({"message": "tempo", "bpm": 133.5}));
        assert_eq!((s.project.tempo, s.dirty, s.can_undo()), (133.5, true, false));
        assert_eq!(s.inspect()["controllers"]["clock_in"], json!(133.5));
        assert_eq!(s.inspect()["controllers"]["midi_clock_in"], json!(true));
        run(&mut s, "controller.clock", json!({"message": "tempo", "bpm": 9000}));
        assert_eq!(s.project.tempo, TEMPO_RANGE.1);
        for bad in [json!({}), json!({"message": "rewind"}), json!({"message": "position"}), json!({"message": "tempo"})] {
            assert!(s.execute("controller.clock", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn time_code_is_switched_on_at_a_frame_rate() {
        let mut s = Session::default();
        assert_eq!(s.controllers.switches.timecode_fps, 25);
        assert_eq!(run(&mut s, "options.midiTimecode", json!({})), json!({"on": true, "fps": 25}));
        assert_eq!(run(&mut s, "options.midiTimecode", json!({})), json!({"on": false, "fps": 25}));
        assert_eq!(run(&mut s, "options.midiTimecode", json!({"fps": 30})), json!({"on": true, "fps": 30}), "a rate switches it on");
        assert_eq!(run(&mut s, "options.midiTimecode", json!({"on": false})), json!({"on": false, "fps": 30}));
        assert!(s.execute("options.midiTimecode", &json!({"fps": 29.97})).is_err());
        assert_eq!(s.inspect()["controllers"]["timecode_fps"], json!(30));
    }

    #[test]
    fn program_change_queues_bank_select_and_program_messages() {
        let mut s = Session::default();
        assert!(s.execute("midi.programChange", &json!({"program": 19})).is_err(), "refused while MIDI output is off");
        run(&mut s, "options.midiOutput", json!({"on": true}));
        let out = run(&mut s, "midi.programChange", json!({"program": 19}));
        assert_eq!(out["sent"], json!([[0xC0, 19]]));
        assert_eq!(s.controllers.take_midi_out(), vec![vec![0xC0, 19]]);
        let banked = run(&mut s, "midi.programChange", json!({"channel": 2, "bank_msb": 1, "bank_lsb": 3, "program": 0}));
        assert_eq!(banked["sent"], json!([[0xB2, 0, 1], [0xB2, 32, 3], [0xC2, 0]]));
        assert_eq!(s.controllers.take_midi_out(), vec![vec![0xB2, 0, 1], vec![0xB2, 32, 3], vec![0xC2, 0]]);
        for bad in [json!({}), json!({"program": 128}), json!({"program": -1}), json!({"program": 0, "channel": 16}), json!({"program": 1.5})] {
            assert!(s.execute("midi.programChange", &bad).is_err(), "{bad}");
        }
        for i in 0..=MAX_MIDI_OUTBOX {
            run(&mut s, "midi.programChange", json!({"program": i % 128}));
        }
        let drained = s.controllers.take_midi_out();
        assert_eq!(drained.len(), MAX_MIDI_OUTBOX, "outbox stays bounded");
        assert_eq!(drained.first(), Some(&vec![0xC0, 1]), "oldest message dropped first");
        assert_eq!(drained.last(), Some(&vec![0xC0, 0]));
    }
}
