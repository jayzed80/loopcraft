//! Controllers: the last tweaked parameter, MIDI remote control (hardware controllers linked to
//! parameters), the switches for MIDI output and sync, and the transport following an external
//! MIDI clock.
//!
//! `tweaked` runs after every command and recognises the ones that set a parameter (volume, pan
//! and pitch of channels, their note settings, volume, pan and sends of mixer tracks, plugin
//! parameters, effect mix and switch, the tempo, a control of the control surface), so no control has to report what it changed. A link ([`ControllerLink`]) is project data: its target is one of
//! the project's channels or mixer tracks. The switches belong to the machine and are kept with
//! the preferences, as are the global links ([`crate::prefs::Prefs::global_links`]), which work in
//! every project: a controller the project has a link of its own for moves that link, and a
//! global link whose target the project lacks is skipped. Making a link global or the project's
//! again changes the project's links as an undo step; the global links are not undone.
//!
//! A frontend sends what its MIDI inputs deliver through `controller.input`. A value lands on its
//! target through [`loopcraft_project::Project::apply_automation`], the one place that maps 0–1
//! onto a target's own range (automation clips go the same way). Controller moves, and links
//! learned from one, are not undo steps: a hardware knob has no "before" to go back to, and a
//! sweep would bury the history. Undoing an earlier step takes the moves made since with it.
//! While automation is recorded, a move is written into its parameter's curve as a fader's is
//! ([`crate::autoedit`]), and the pass is one undo step. Undoing the pass also removes any
//! controller link learned during it.
//!
//! What another device's clock says arrives as `controller.clock`: its start, continue, stop and
//! song position move the transport, and the tempo the frontend works out from its clocks
//! (`loopcraft_midi::sync::Follower`) becomes the project's, neither of them undo steps.
//!
//! `midi.programChange` queues a program change (with bank select) in [`Controllers::outbox`]
//! for the frontend to send to its MIDI output port; it is no undo step either.

use std::collections::VecDeque;

use loopcraft_audio::{LeadIn, Renderer};
use loopcraft_midi::sync::{MAX_POSITION, Rate};
use loopcraft_project::{ChannelSettings, ControllerLink, Mapping, PITCH_BEND, Project, STEP, Setting, TEMPO_RANGE, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{
    Command, as_flag, automation_add, cmd, describe, flag, index, missing, need, need_index, no_history, num, param_index, parse_target, text, toggle,
};
use crate::{Error, Result, Session};

const MAX_PROGRAM_CHANGES: usize = 256;

const ON: &str = "on? (toggles when omitted)";
const OPEN: &str = "open? (toggles when omitted)";
/// Most links a project keeps, and most parameters that wait for a controller.
pub use loopcraft_project::MAX_LINKS;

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
    cmd("options.midiAutoAccept", "Auto accept detected controller", "", "", ON, |s, p| switch(s, p, |c| &mut c.switches.auto_accept)),
    cmd("view.remoteControl", "Remote control", "View/Remote control", "", OPEN, |s, p| {
        let was_open = s.view.remote_control;
        let result = toggle(s, p, |v| &mut v.remote_control)?;
        if was_open && !s.view.remote_control && (!s.controllers.switches.auto_accept || s.controllers.detected.is_some()) {
            s.controllers.stop_waiting();
        }
        Ok(result)
    }),
    cmd("view.touchController", "Touch controller", "View/Touch controller", "", OPEN, |s, p| toggle(s, p, |v| &mut v.touch_controller)),
    cmd(
        "controller.learn",
        "Link to controller",
        "",
        "",
        "target? (as automation.add takes it; the last tweaked parameter when omitted), global? (the link learned works in every project), \
         cancel? (nothing waits any more), accept? (links the controller detected to the first parameter waiting)",
        learn,
    ),
    cmd(
        "controller.link",
        "Link a controller",
        "",
        "",
        "target (as automation.add takes it), cc (0–127; 128 is the pitch wheel), channel? (MIDI channel 0–15), \
         global? (kept with the preferences: works in every project that has the target, where the project has no link for the controller)",
        link,
    ),
    cmd(
        "controller.unlink",
        "Remove controller link",
        "",
        "",
        "link (its place in the project's controllers, or in the global links with global), global?",
        unlink,
    ),
    cmd(
        "controller.global",
        "Make controller link global or per-project",
        "",
        "",
        "link (its place in the list it is in), global (true: the project's link there works in every project; false: the global link there becomes this project's)",
        regroup,
    ),
    cmd(
        "controller.set",
        "Set controller mapping",
        "",
        "",
        "link (its place in the project's controllers, or in the global links with global), \
         mapping (default|inverted|log|inverted-log|switch|first-half|last-half), global?",
        set_mapping,
    ),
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
        "Send MIDI program change",
        "",
        "",
        "program (0–127), channel? (MIDI channel 0–15), msb? (bank select MSB, CC 0, 0–127), lsb? (bank select LSB, CC 32, 0–127)",
        program_change,
    )),
];

/// A program change for the MIDI output port, with the bank select bytes sent before it when given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ProgramChange {
    pub channel: u8,
    pub program: u8,
    pub msb: Option<u8>,
    pub lsb: Option<u8>,
}

impl ProgramChange {
    /// The messages as they go out: bank select MSB (CC 0), LSB (CC 32), then the program change.
    pub fn messages(&self) -> Vec<Vec<u8>> {
        let cc = |number: u8, value: Option<u8>| value.map(|value| vec![0xB0 | self.channel, number, value]);
        cc(0, self.msb).into_iter().chain(cc(32, self.lsb)).chain([vec![0xC0 | self.channel, self.program]]).collect()
    }
}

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
    /// A parameter waiting for a controller is linked to the first one that moves. Off, the
    /// controller is only detected, and Accept links it.
    pub auto_accept: bool,
}

impl Default for Switches {
    fn default() -> Self {
        Switches {
            midi_remote: false,
            midi_output: false,
            midi_sync: false,
            midi_clock_in: false,
            midi_timecode: false,
            timecode_fps: Rate::default().fps(),
            auto_accept: true,
        }
    }
}

/// A parameter and what to call it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Tweak {
    pub target: Target,
    pub label: String,
}

/// A parameter that waits for a controller, and whether the link learned for it works in every
/// project (`global` in `engine.inspect`, left out when not).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Waiting {
    #[serde(flatten)]
    pub target: Target,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub global: bool,
}

/// The controller state of a session; `controllers` in `engine.inspect`. The links themselves
/// are in the project and the preferences.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Controllers {
    #[serde(flatten)]
    pub switches: Switches,
    /// Every parameter that is tweaked waits for a controller.
    pub multilink: bool,
    pub last_tweaked: Option<Tweak>,
    /// The parameters waiting for a controller: the first to wait is the first linked.
    pub learning: VecDeque<Waiting>,
    /// The controller the last link was learned from. What more it sends moves that link; it
    /// does not take the next parameter in line.
    #[serde(skip)]
    learned: Option<(u8, u8)>,
    /// With auto accept off: the controller (MIDI channel, controller number) that last moved
    /// while a parameter waited, for Accept to link.
    pub(crate) detected: Option<(u8, u8)>,
    /// The Peak Controller (mixer track, slot) that waits to be linked: the next parameter that
    /// is tweaked is what it drives (`mixer.linkEffect`).
    pub linking: Option<(usize, usize)>,
    /// The tempo last heard from an external clock, once one has been followed.
    pub clock_in: Option<f32>,
    /// The program change last asked for (`midi.programChange`).
    pub program: ProgramChange,
    /// Whether this session has a host that can deliver MIDI output.
    #[serde(skip)]
    pub has_output_host: bool,
    /// The selected output last reported available by the MIDI host.
    #[serde(skip)]
    pub available_output: Option<String>,
    /// Program changes in command order, each with the port selected when it was requested.
    #[serde(skip)]
    pub outbox: Vec<(String, ProgramChange)>,
}

/// How the learn queue handles an incoming hardware control.
pub enum Learn {
    Pass,
    Detected,
    /// The link learned, and whether it is global.
    Link(ControllerLink, bool),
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
            "options.midiAutoAccept" => self.switches.auto_accept,
            _ => return None,
        })
    }

    /// What a move of the controller `source` (MIDI channel, controller number) does while
    /// parameters wait, as `controller.input` takes it. A repeated move from the last learned
    /// controller continues to drive its link. With auto accept off the controller is only
    /// detected, and the detection belongs to the first waiting target until that target leaves
    /// the queue. On, it links the first parameter waiting, with whether the link is global
    /// (`Pass` when the parameter has left the project since; it is still taken from the queue).
    pub fn learn(&mut self, project: &Project, source: (u8, u8)) -> Learn {
        if self.learned == Some(source) || self.learning.is_empty() {
            return Learn::Pass;
        }
        if !self.switches.auto_accept {
            self.detected = Some(source);
            return Learn::Detected;
        }
        self.detected = None;
        self.learned = Some(source);
        match self.learning.pop_front() {
            Some(Waiting { target, global }) if project.automation_scale(&target).is_some() => {
                Learn::Link(ControllerLink { channel: source.0, cc: source.1, target, mapping: Mapping::Default }, global)
            }
            _ => Learn::Pass,
        }
    }

    /// The link Accept makes: the controller detected, to the first parameter waiting.
    pub fn detected(&self) -> Option<ControllerLink> {
        let (channel, cc) = self.detected?;
        Some(ControllerLink { channel, cc, target: self.learning.front()?.target.clone(), mapping: Mapping::Default })
    }

    /// A detected source stays with the first request, including when its target is renumbered.
    pub(crate) fn retain_waiting(&mut self, mut keep: impl FnMut(&mut Target) -> bool) {
        if let Some(mut first) = self.learning.pop_front() {
            let survives = keep(&mut first.target);
            self.learning.retain_mut(|waiting| keep(&mut waiting.target));
            if survives {
                self.learning.push_front(first);
            } else {
                self.detected = None;
            }
        }
    }

    /// Nothing waits for a controller any more.
    pub(crate) fn stop_waiting(&mut self) {
        self.learning.clear();
        self.detected = None;
    }

    /// The controller (MIDI channel, controller number) the last link was learned from.
    pub fn learned(&self) -> Option<(u8, u8)> {
        self.learned
    }

    /// Another project: what was tweaked and what waited were the old one's.
    pub(crate) fn forget(&mut self) {
        (self.last_tweaked, self.learned, self.linking) = (None, None, None);
        self.stop_waiting();
    }

    /// Puts `target` in line, once (a per-project link until said otherwise); `None` when the line is full.
    fn wait_for(&mut self, target: Target) -> Option<&mut Waiting> {
        if self.learning.is_empty() {
            // What was detected was for a parameter that no longer waits.
            self.detected = None;
            if !self.switches.auto_accept {
                self.learned = None;
            }
        }
        let at = match self.learning.iter().position(|waiting| waiting.target == target) {
            Some(at) => at,
            None if self.learning.len() < MAX_LINKS => {
                self.learning.push_back(Waiting { target, global: false });
                self.learning.len() - 1
            }
            None => return None,
        };
        self.learning.get_mut(at)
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
                _ if p.get("enabled").and_then(as_flag).is_some() => Target::EffectEnabled { insert, slot },
                _ => return None,
            }
        }
        _ => return None,
    })
}

/// The parameter the command `id` with `p` moved, as recorded automation takes it: what
/// [`target_of`] names, or what a linked controller moved with remote control on.
pub(crate) fn moved(s: &Session, id: &str, p: &Value) -> Option<Target> {
    if id != "controller.input" {
        return target_of(s, id, p);
    }
    if !s.controllers.switches.midi_remote {
        return None;
    }
    let source = source(p).ok()?;
    if s.controllers.detected == Some(source) {
        return None;
    }
    linked(&s.project, source).map(|l| l.target)
}

/// A preference link remembers which built-in plugin parameter occupied its target index.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GlobalLink {
    #[serde(flatten)]
    pub link: ControllerLink,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parameter: Option<(String, String)>,
}

fn parameter(project: &Project, target: &Target) -> Option<(&'static str, &'static str)> {
    let (kind, param) = match *target {
        Target::ChannelParam { channel, param } => (project.channels.iter().find(|ch| ch.id == channel)?.plugin.kind, param),
        Target::EffectParam { insert, slot, param } => (project.mixer.get(insert)?.effects.get(slot)?.plugin.kind, param),
        _ => return None,
    };
    Some((kind.id(), kind.params().get(param)?.id))
}

impl GlobalLink {
    pub fn new(project: &Project, link: ControllerLink) -> Self {
        let parameter = parameter(project, &link.target).map(|(kind, id)| (kind.to_owned(), id.to_owned()));
        Self { link, parameter }
    }

    pub fn target(&self, project: &Project) -> Option<&Target> {
        let target = &self.link.target;
        if matches!(target, Target::ChannelParam { .. } | Target::EffectParam { .. }) {
            let (kind, id) = self.parameter.as_ref()?;
            (parameter(project, target)? == (kind.as_str(), id.as_str())).then_some(target)
        } else {
            project.automation_scale(target).map(|_| target)
        }
    }
}

/// What the controller `source` (MIDI channel, controller number) moves in `project`: its link in
/// `links`, else its link in `global` when the project has that target.
pub fn resolve<'a>(project: &Project, links: &'a [ControllerLink], global: &'a [GlobalLink], source: (u8, u8)) -> Option<&'a ControllerLink> {
    let matches = |link: &ControllerLink| (link.channel, link.cc) == source;
    links.iter().find(|link| matches(link)).or_else(|| {
        let global = global.iter().find(|global| matches(&global.link))?;
        global.target(project).map(|_| &global.link)
    })
}

/// The link of the controller `source` (MIDI channel, controller number) in `project`: its own,
/// or a global one.
pub fn linked(project: &Project, source: (u8, u8)) -> Option<ControllerLink> {
    crate::prefs::with(|prefs| resolve(project, &project.controllers, &prefs.global_links, source).cloned())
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
    *on = flag(p, "on")?.unwrap_or(!*on);
    let on = *on;
    // The renderer sends the notes and the clock, at their frames: it hears of the switch at once,
    // so a song started straight after is sent from its first frame.
    let Switches { midi_output, midi_sync, .. } = s.controllers.switches;
    s.with_renderer(|r| r.set_midi_out(midi_output, midi_sync));
    Ok(json!({"on": on}))
}

/// As [`switch`]; a frame rate given switches it on at that rate.
fn timecode(s: &mut Session, p: &Value) -> Result<Value> {
    let fps = match num(p, "fps") {
        Some(fps) if [24.0, 25.0, 30.0].contains(&fps) => Some(fps as u8),
        Some(fps) => return Err(Error::BadParam(format!("fps {fps} is not 24, 25 or 30"))),
        None => None,
    };
    let switches = &mut s.controllers.switches;
    switches.midi_timecode = flag(p, "on")?.unwrap_or(fps.is_some() || !switches.midi_timecode);
    switches.timecode_fps = fps.unwrap_or(switches.timecode_fps);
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

/// Queues a program change for the MIDI output port; the frontend sends it on its next frame.
fn program_change(s: &mut Session, p: &Value) -> Result<Value> {
    // A data byte: 0–127, `None` when omitted.
    let byte = |key: &str| match p.get(key).filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(_) => match need_index(p, key)? {
            n @ 0..=127 => Ok(Some(n as u8)),
            n => Err(Error::BadParam(format!("'{key}' {n} is not 0–127"))),
        },
    };
    let program = byte("program")?.ok_or_else(|| Error::BadParam("'program' (number) is required".into()))?;
    let channel = byte("channel")?.unwrap_or(0);
    if channel > 15 {
        return Err(Error::BadParam(format!("'channel' {channel} is not 0–15")));
    }
    let change = ProgramChange { channel, program, msb: byte("msb")?, lsb: byte("lsb")? };
    let port = s.prefs().midi_output_port;
    let c = &mut s.controllers;
    let mut queued = false;
    let mut out = json!(change);
    if !c.has_output_host {
        out["warning"] = json!("no MIDI output host: connect to the desktop app with loopcraft-cli mcp --bridge <port>");
    } else if port.is_empty() {
        out["warning"] = json!("no MIDI output port is picked: choose one in Options > MIDI settings");
    } else {
        if c.outbox.len() >= MAX_PROGRAM_CHANGES {
            return Err(Error::BadParam("MIDI program change queue is full".into()));
        }
        if c.available_output.as_ref() != Some(&port) {
            out["warning"] = json!(format!("MIDI output port '{port}' has not been confirmed open"));
        }
        c.outbox.push((port, change));
        queued = true;
    }
    c.program = change;
    // Played from here, the song's first notes wait for the sound they are to play.
    if queued {
        s.with_renderer(|r| r.hold_midi());
    }
    Ok(out)
}

fn multilink(s: &mut Session, p: &Value) -> Result<Value> {
    let out = switch(s, p, |c| &mut c.multilink)?;
    let c = &mut s.controllers;
    if c.multilink {
        // Linking is pointless unheard.
        c.switches.midi_remote = true;
    } else {
        // What still waited was only waiting because of the switch.
        c.stop_waiting();
    }
    Ok(out)
}

/// The target a command names, checked against the project. A MIDI controller does not drive an
/// installed plugin's parameter: its moves are written into the project, which keeps no value
/// for one ([`loopcraft_project::Project::plugin_param`]).
fn target(s: &Session, p: &Value) -> Result<(Target, String)> {
    let target = parse_target(p)?;
    let label = midi_target_label(s, &target)?;
    Ok((target, label))
}

fn midi_target_label(s: &Session, target: &Target) -> Result<String> {
    if matches!(target, Target::ChannelPluginParam { .. } | Target::EffectPluginParam { .. }) {
        return Err(Error::BadParam(
            "a MIDI controller cannot drive an installed plugin's parameter: use an automation clip, or a Peak or Envelope Controller".into(),
        ));
    }
    Ok(describe(s, target)?.0)
}

/// The controller a command names: (MIDI channel, controller number).
fn source(p: &Value) -> Result<(u8, u8)> {
    let cc = need_index(p, "cc")?;
    let channel = if p["channel"].is_null() { 0 } else { need_index(p, "channel")? };
    if cc > usize::from(PITCH_BEND) || channel > 15 {
        return Err(Error::BadParam(format!("'cc' is 0–{PITCH_BEND} and 'channel' 0–15")));
    }
    Ok((channel as u8, cc as u8))
}

fn learn(s: &mut Session, p: &Value) -> Result<Value> {
    if flag(p, "cancel")? == Some(true) {
        s.controllers.stop_waiting();
        return Ok(json!({"waiting": 0}));
    }
    if flag(p, "accept")? == Some(true) {
        let link = s.controllers.detected().ok_or_else(|| Error::NotFound("no controller has been detected for a parameter waiting".into()))?;
        let label = target(s, &json!({"target": link.target}))?.1;
        let source = (link.channel, link.cc);
        let global = s.controllers.learning.front().is_some_and(|waiting| waiting.global);
        let (at, warning) = connect(s, link, global)?;
        let c = &mut s.controllers;
        c.learning.pop_front();
        // As if learned: what more it sends moves the link, it is not detected for the next parameter.
        (c.learned, c.detected) = (Some(source), None);
        let mut out = json!({"link": at, "label": label, "waiting": c.learning.len()});
        if global {
            out["global"] = json!(true);
        }
        return Ok(warned(out, warning));
    }
    let (target, label) = if p.get("target").is_some() { target(s, p)? } else { target(s, &json!({"target": last_tweaked(s)?}))? };
    let global = flag(p, "global")?.unwrap_or(false);
    let c = &mut s.controllers;
    // Asked for by name: the next controller is the one, even the one that was just linked.
    (c.switches.midi_remote, c.learned) = (true, None);
    if let Some(waiting) = c.wait_for(target) {
        waiting.global = global;
    }
    Ok(json!({"waiting": c.learning.len(), "label": label}))
}

/// Adds `link` to the project's links, or to the global ones; with it, why the global ones were
/// not saved (null when they were, or are untouched).
fn connect(s: &mut Session, link: ControllerLink, global: bool) -> Result<(usize, Value)> {
    if global {
        let global = GlobalLink::new(&s.project, link);
        crate::prefs::edit_global_links(|links| relink_global(links, global))
    } else {
        Ok((relink(&mut s.edit().controllers, link)?, Value::Null))
    }
}

/// `out`, with the warning the preference save gave when there is one.
fn warned(mut out: Value, warning: Value) -> Value {
    if !warning.is_null() {
        out["warning"] = warning;
    }
    out
}

/// One parameter per controller and one controller per parameter: a new link replaces both.
pub fn relink(links: &mut Vec<ControllerLink>, link: ControllerLink) -> Result<usize> {
    links.retain(|l| (l.channel, l.cc) != (link.channel, link.cc) && l.target != link.target);
    append_link(links, link)
}

pub fn relink_global(links: &mut Vec<GlobalLink>, global: GlobalLink) -> Result<usize> {
    let link = &global.link;
    links.retain(|l| (l.link.channel, l.link.cc) != (link.channel, link.cc) && (l.link.target != link.target || l.parameter != global.parameter));
    append_link(links, global)
}

fn append_link<T>(links: &mut Vec<T>, link: T) -> Result<usize> {
    if links.len() >= MAX_LINKS {
        return Err(Error::BadParam(format!("a project, and the global links, hold at most {MAX_LINKS} controller links each")));
    }
    links.push(link);
    Ok(links.len() - 1)
}

/// Takes the link at `i` out of `links`.
fn take<T>(links: &mut Vec<T>, i: usize) -> Result<T> {
    if i >= links.len() {
        return Err(missing("controller link", i));
    }
    Ok(links.remove(i))
}

fn link(s: &mut Session, p: &Value) -> Result<Value> {
    let ((target, label), (channel, cc)) = (target(s, p)?, source(p)?);
    let global = flag(p, "global")?.unwrap_or(false);
    let (at, warning) = connect(s, ControllerLink { channel, cc, target, mapping: Mapping::Default }, global)?;
    let out = if global { json!({"link": at, "label": label, "global": true}) } else { json!({"link": at, "label": label}) };
    Ok(warned(out, warning))
}

fn unlink(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "link")?;
    if flag(p, "global")? == Some(true) {
        let (_, warning) = crate::prefs::edit_global_links(|links| take(links, i))?;
        return Ok(warned(Value::Null, warning));
    }
    take(&mut s.edit().controllers, i)?;
    Ok(Value::Null)
}

/// Moves a link between the project's links and the global ones. One that joins the project must
/// name something the project has.
fn regroup(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "link")?;
    let global = flag(p, "global")?.ok_or_else(|| Error::BadParam("'global' (true or false: the list the link goes to) is required".into()))?;
    if global {
        let link = s.project.controllers.get(i).cloned().ok_or_else(|| missing("controller link", i))?;
        midi_target_label(s, &link.target)?;
        let (at, warning) = connect(s, link, true)?;
        take(&mut s.edit().controllers, i)?;
        return Ok(warned(json!({"link": at, "global": true}), warning));
    }
    let link = crate::prefs::with(|prefs| prefs.global_links.get(i).cloned()).ok_or_else(|| missing("global controller link", i))?;
    link.target(&s.project).ok_or_else(|| Error::NotFound("global controller target is missing".into()))?;
    let at = relink(&mut s.edit().controllers, link.link)?;
    let (_, warning) = crate::prefs::edit_global_links(|links| take(links, i))?;
    Ok(warned(json!({"link": at, "global": false}), warning))
}

fn set_mapping(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "link")?;
    let mapping: Mapping = serde_json::from_value(p["mapping"].clone())
        .map_err(|_| Error::BadParam("'mapping' is default, inverted, log, inverted-log, switch, first-half or last-half".into()))?;
    if flag(p, "global")? == Some(true) {
        let (_, warning) = crate::prefs::edit_global_links(|links| {
            links.get_mut(i).ok_or_else(|| missing("global controller link", i))?.link.mapping = mapping;
            Ok(())
        })?;
        return Ok(warned(json!({"mapping": mapping}), warning));
    }
    s.edit().controllers.get_mut(i).ok_or_else(|| missing("controller link", i))?.mapping = mapping;
    Ok(json!({"mapping": mapping}))
}

fn input(s: &mut Session, p: &Value) -> Result<Value> {
    let ((channel, cc), value) = (source(p)?, need(p, "value")? as f32);
    if !s.controllers.switches.midi_remote {
        return Ok(json!({"ignored": true}));
    }
    let warning = match s.controllers.learn(&s.project, (channel, cc)) {
        Learn::Detected => return Ok(json!({"linked": false})),
        Learn::Link(link, global) => connect(s, link, global)?.1,
        Learn::Pass => Value::Null,
    };
    let Some(link) = linked(&s.project, (channel, cc)) else {
        return Ok(warned(json!({"linked": false}), warning));
    };
    let (target, level) = (link.target, link.mapping.apply(value));
    s.edit().apply_automation(&target, level);
    // Not an undo step (see the module notes) unless automation records it, but still a change worth saving.
    s.dirty = true;
    Ok(warned(json!({"linked": true, "target": target}), warning))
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
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]);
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
            // A negative or fractional place names no link, not the first or a nearby one.
            ("controller.unlink", json!({"link": -1})),
            ("controller.unlink", json!({"link": 0.7})),
            ("controller.unlink", json!({"link": 1.9})),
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
    fn with_auto_accept_off_the_detected_controller_waits_for_accept_or_cancel() {
        let mut s = Session::default();
        let cc = |s: &mut Session, cc: u8| run(s, "controller.input", json!({"cc": cc, "value": 0.9}));
        assert_eq!(s.controllers.checked("options.midiAutoAccept"), Some(true), "on by default, as linking always was");
        assert_eq!(run(&mut s, "options.midiAutoAccept", json!({})), json!({"on": false}));
        assert!(!s.prefs().controllers.auto_accept, "kept with the switches in the preferences");
        assert!(s.execute("controller.learn", &json!({"accept": true})).is_err(), "nothing waits");

        // Detected, not linked: the last controller that moved is the one shown, and nothing moves.
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        let was = s.project.channels[0].volume;
        cc(&mut s, 7);
        cc(&mut s, 10);
        assert!(s.project.controllers.is_empty() && s.project.channels[0].volume == was);
        assert_eq!(s.controllers.detected().as_ref().map(source_name).as_deref(), Some("CC 10 (ch 1)"));
        assert_eq!(s.inspect()["controllers"]["detected"], json!([0, 10]));

        // Accept links it as Link a controller does; what it sends next moves the parameter.
        assert_eq!(run(&mut s, "controller.learn", json!({"accept": true})), json!({"link": 0, "label": "Kick volume", "waiting": 0}));
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 10, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]);
        assert!(s.controllers.detected().is_none() && s.controllers.learning.is_empty());
        run(&mut s, "controller.input", json!({"cc": 10, "value": 0.25}));
        assert_eq!(s.project.channels[0].volume, 0.25);

        // Cancel stops waiting and forgets what was detected.
        run(&mut s, "controller.learn", json!({"target": {"type": "tempo"}}));
        cc(&mut s, 20);
        assert!(s.controllers.detected().is_some());
        run(&mut s, "controller.learn", json!({"cancel": true}));
        assert!(s.controllers.detected.is_none() && s.controllers.learning.is_empty());
        assert!(s.execute("controller.learn", &json!({"accept": true})).is_err());

        // What was detected for a parameter that left the project is not accepted for the next one.
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": 2}}));
        run(&mut s, "controller.learn", json!({"target": {"type": "tempo"}}));
        cc(&mut s, 30);
        run(&mut s, "channel.remove", json!({"channel": 1}));
        assert!(s.controllers.detected().is_none() && s.controllers.learning.len() == 1);
        assert_eq!(s.project.controllers.len(), 1);
    }

    #[test]
    fn automatic_learning_discards_the_detection_for_the_target_it_links() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        run(&mut s, "controller.learn", json!({"target": {"type": "tempo"}}));
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.1}));
        run(&mut s, "options.midiAutoAccept", json!({"on": true}));
        run(&mut s, "controller.input", json!({"cc": 10, "value": 0.2}));
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 10, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]);
        assert_eq!(s.controllers.learning, [Waiting { target: Target::Tempo, global: false }]);
        assert!(s.controllers.detected().is_none());
        assert!(s.execute("controller.learn", &json!({"accept": true})).is_err());
    }

    #[test]
    fn removing_a_later_target_preserves_the_first_targets_detection() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        for channel in [1, 2] {
            run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": channel}}));
        }
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.1}));
        run(&mut s, "channel.remove", json!({"channel": 1}));
        run(&mut s, "controller.learn", json!({"accept": true}));
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 1 }, mapping: Mapping::Default }]);
    }

    #[test]
    fn undoing_a_tempo_edit_preserves_controller_learning_order() {
        let mut s = Session::default();
        run(&mut s, "controller.learn", json!({"target": {"type": "insert-volume", "insert": 1}}));
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": 1}}));
        run(&mut s, "transport.tempo", json!({"bpm": 90}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        assert_eq!(s.project.controllers[0].target, Target::InsertVolume { insert: 1 });
        assert_eq!(s.controllers.learning, [Waiting { target: Target::ChannelVolume { channel: 1 }, global: false }]);
    }

    #[test]
    fn undoing_a_channel_addition_cancels_its_request_before_the_id_is_reused() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        let channel = run(&mut s, "channel.add", json!({"kind": "pluck"}))["id"].clone();
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": channel}}));
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        assert!(s.controllers.detected().is_some());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(run(&mut s, "channel.add", json!({"kind": "sampler"}))["id"], channel);
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        assert!(s.controllers.learning.is_empty() && s.controllers.detected.is_none());
        assert!(s.execute("controller.learn", &json!({"accept": true})).is_err());
        assert!(s.project.controllers.is_empty());
    }

    #[test]
    fn undo_and_redo_keep_a_detection_when_only_a_later_target_disappears() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        let channel = run(&mut s, "channel.add", json!({"kind": "pluck"}))["id"].clone();
        run(&mut s, "controller.learn", json!({"target": {"type": "insert-volume", "insert": 1}}));
        run(&mut s, "controller.learn", json!({"target": {"type": "channel-volume", "channel": channel}}));
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.redo", json!({}));
        run(&mut s, "controller.learn", json!({"accept": true}));
        assert_eq!(s.project.controllers, [ControllerLink { channel: 0, cc: 7, target: Target::InsertVolume { insert: 1 }, mapping: Mapping::Default }]);
        assert!(s.controllers.learning.is_empty());
    }

    #[test]
    fn undo_cancels_learning_for_a_mixer_track_that_may_have_moved() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        run(&mut s, "mixer.set", json!({"insert": 1, "name": "Drums"}));
        run(&mut s, "mixer.moveInsert", json!({"insert": 1, "to": 3}));
        run(&mut s, "controller.learn", json!({"target": {"type": "insert-volume", "insert": 3}}));
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        assert!(s.controllers.detected().is_some());
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.mixer[1].name, "Drums");
        run(&mut s, "controller.input", json!({"cc": 7, "value": 0.5}));
        assert!(s.controllers.learning.is_empty());
        assert!(s.controllers.detected().is_none());
        assert!(s.execute("controller.learn", &json!({"accept": true})).is_err());
        assert!(s.project.controllers.is_empty());
    }

    #[test]
    fn a_mapping_shapes_how_a_controller_moves_its_parameter() {
        let mut s = Session::default();
        run(&mut s, "options.midiRemote", json!({"on": true}));
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 7}));
        let level = |s: &mut Session, mapping: &str, value: f32| {
            run(s, "controller.set", json!({"link": 0, "mapping": mapping}));
            run(s, "controller.input", json!({"cc": 7, "value": value}));
            s.project.channels[0].volume
        };
        assert_eq!(level(&mut s, "inverted", 0.25), 0.75);
        assert_eq!((level(&mut s, "switch", 0.49), level(&mut s, "switch", 0.51)), (0.0, 1.0));
        assert_eq!((level(&mut s, "first-half", 1.0), level(&mut s, "last-half", 0.0)), (0.5, 0.5));
        for curve in ["log", "inverted-log"] {
            assert_eq!((level(&mut s, curve, 0.0), level(&mut s, curve, 1.0)), (0.0, 1.0), "{curve}");
        }
        assert!(level(&mut s, "log", 0.5) > 0.5 && level(&mut s, "inverted-log", 0.5) < 0.5);
        assert_eq!(level(&mut s, "default", 0.3), 0.3);

        // Setting it is an undo step; a saved project keeps it, and one saved before mappings loads as Default.
        run(&mut s, "controller.set", json!({"link": 0, "mapping": "switch"}));
        run(&mut s, "controller.set", json!({"link": 0, "mapping": "inverted"}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.controllers[0].mapping, Mapping::Switch);
        let saved: Project = serde_json::from_str(&serde_json::to_string(&*s.project).unwrap()).unwrap();
        assert_eq!(saved.controllers[0].mapping, Mapping::Switch);
        let old: ControllerLink = serde_json::from_value(json!({"channel": 0, "cc": 7, "target": {"type": "tempo"}})).unwrap();
        assert_eq!(old.mapping, Mapping::Default);
        assert_eq!(json!(old), json!({"channel": 0, "cc": 7, "target": {"type": "tempo"}}), "Default is not written");

        let missing = s.execute("controller.set", &json!({"link": 1, "mapping": "inverted"})).unwrap_err();
        assert!(matches!(missing, Error::NotFound(link) if link == "controller link 1"));
        for bad in [json!({"link": 0, "mapping": "upside-down"}), json!({"link": 0}), json!({"mapping": "log"})] {
            assert!(s.execute("controller.set", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project.controllers[0].mapping, Mapping::Switch);
    }

    #[test]
    fn mappings_stay_in_range_for_any_input() {
        for mapping in Mapping::ALL {
            for value in [f32::NAN, f32::NEG_INFINITY, -1.0, 0.0, 0.25, 0.5, 1.0, 2.0, f32::INFINITY] {
                let level = mapping.apply(value);
                assert!((0.0..=1.0).contains(&level), "{mapping:?} {value} gave {level}");
            }
        }
    }

    #[test]
    fn fractional_controller_numbers_cannot_relink_or_move_a_parameter() {
        let mut s = Session::default();
        run(&mut s, "options.midiRemote", json!({"on": true}));
        run(&mut s, "controller.link", json!({"target": {"type": "tempo"}, "cc": 7.0, "channel": 2.0}));
        let links = s.project.controllers.clone();
        let tempo = s.project.tempo;
        for (cc, channel) in [(7.5, 2.0), (7.0, 2.5), (127.9, 2.0)] {
            let link = json!({"target": {"type": "channel-volume", "channel": 1}, "cc": cc, "channel": channel});
            assert!(s.execute("controller.link", &link).is_err());
            assert!(s.execute("controller.input", &json!({"cc": cc, "channel": channel, "value": 1})).is_err());
        }
        assert_eq!(s.project.controllers, links);
        assert_eq!(s.project.tempo, tempo);
        run(&mut s, "controller.input", json!({"cc": 7, "channel": 2, "value": 1}));
        assert_ne!(s.project.tempo, tempo);
    }

    #[test]
    fn a_negative_or_fractional_place_unlinks_nothing() {
        let mut s = Session::default();
        run(&mut s, "controller.link", json!({"target": {"type": "tempo"}, "cc": 1}));
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": 1}, "cc": 2}));
        let (links, steps) = (s.project.controllers.clone(), s.history().0.len());
        for link in [json!(-1), json!(-0.5), json!(0.7), json!(1.9), json!(2), json!("0"), Value::Null] {
            assert!(s.execute("controller.unlink", &json!({"link": link})).is_err(), "{link}");
        }
        assert_eq!((&s.project.controllers, s.history().0.len()), (&links, steps));
        run(&mut s, "controller.unlink", json!({"link": 1.0}));
        assert_eq!(s.project.controllers, links[..1]);
    }

    #[test]
    fn a_new_manual_multilink_queue_can_detect_the_last_accepted_controller() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        run(&mut s, "options.multilink", json!({"on": true}));
        run(&mut s, "channel.set", json!({"channel": 0, "volume": 0.4}));
        let turn = |s: &mut Session| run(s, "controller.input", json!({"cc": 7, "value": 1.0}));
        turn(&mut s);
        run(&mut s, "controller.learn", json!({"accept": true}));
        let links = s.project.controllers.clone();
        run(&mut s, "channel.set", json!({"channel": 1, "volume": 0.3}));
        run(&mut s, "transport.tempo", json!({"bpm": 90}));
        turn(&mut s);
        assert_eq!(s.project.controllers, links);
        assert_eq!(s.project.channels[0].volume, 0.4);
        assert_eq!(
            s.controllers.detected(),
            Some(ControllerLink { channel: 0, cc: 7, target: Target::ChannelVolume { channel: 2 }, mapping: Mapping::Default })
        );
        run(&mut s, "controller.learn", json!({"accept": true}));
        turn(&mut s);
        assert_eq!(s.project.channels[1].volume, 1.0);
        assert_eq!(s.controllers.learning, [Waiting { target: Target::Tempo, global: false }]);
        assert!(s.controllers.detected().is_none());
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
    fn a_global_link_moves_its_parameter_in_every_project_unless_the_project_links_the_controller() {
        let mut s = Session::default();
        let master = Target::InsertVolume { insert: 0 };
        let out = run(&mut s, "controller.link", json!({"target": master, "cc": 20, "channel": 0, "global": true}));
        assert_eq!(out, json!({"link": 0, "label": "Master volume", "global": true}));
        assert!(s.project.controllers.is_empty() && !s.can_undo(), "kept with the preferences, not the project");

        // Another project hears it.
        run(&mut s, "file.new", json!({}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        assert_eq!(run(&mut s, "controller.input", json!({"cc": 20, "value": 0.5})), json!({"linked": true, "target": master}));
        let level = s.project.automation_scale(&master).map(|scale| scale.units(0.5));
        assert_eq!(Some(s.project.mixer[0].volume), level);

        // The project's own link on the controller wins; another MIDI channel is another controller.
        let kick = s.project.channels[0].id;
        run(&mut s, "controller.link", json!({"target": {"type": "channel-volume", "channel": kick}, "cc": 20}));
        run(&mut s, "controller.input", json!({"cc": 20, "value": 0.25}));
        assert_eq!((s.project.channels[0].volume, Some(s.project.mixer[0].volume)), (0.25, level));
        let (volumes, master_volume) = (s.project.channels.iter().map(|ch| ch.volume).collect::<Vec<_>>(), s.project.mixer[0].volume);
        assert_eq!(run(&mut s, "controller.input", json!({"cc": 20, "channel": 1, "value": 1.0})), json!({"linked": false}));
        assert_eq!((s.project.channels.iter().map(|ch| ch.volume).collect::<Vec<_>>(), s.project.mixer[0].volume), (volumes, master_volume));

        // Read again from disk, as the next start of the app does, it is still there.
        crate::prefs::reload();
        assert_eq!(
            crate::prefs::global_links(),
            [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 20, target: master, mapping: Mapping::Default })]
        );
    }

    #[test]
    fn accepting_a_detected_controller_keeps_the_link_global_when_it_was_asked_for() {
        let mut s = Session::default();
        run(&mut s, "options.midiAutoAccept", json!({"on": false}));
        let master = Target::InsertVolume { insert: 0 };
        run(&mut s, "controller.learn", json!({"target": master, "global": true}));
        run(&mut s, "controller.input", json!({"cc": 22, "value": 0.5}));
        assert!(crate::prefs::global_links().is_empty() && s.controllers.detected().is_some());
        let out = run(&mut s, "controller.learn", json!({"accept": true}));
        assert_eq!(out, json!({"link": 0, "label": "Master volume", "waiting": 0, "global": true}));
        assert!(s.project.controllers.is_empty());
        assert_eq!(
            crate::prefs::global_links(),
            [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 22, target: master, mapping: Mapping::Default })]
        );
    }

    #[test]
    fn a_global_link_is_learned_moved_between_lists_and_skipped_where_its_target_is_missing() {
        let mut s = Session::default();
        let hat = s.project.channels[2].id;
        let pan = Target::ChannelPan { channel: hat };
        run(&mut s, "controller.learn", json!({"target": pan, "global": true}));
        assert_eq!(s.inspect()["controllers"]["learning"], json!([{"type": "channel-pan", "channel": hat, "global": true}]));
        run(&mut s, "controller.input", json!({"cc": 21, "value": 1.0}));
        assert_eq!((s.project.controllers.len(), s.project.channels[2].pan), (0, 1.0));
        assert_eq!(
            crate::prefs::global_links(),
            [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 21, target: pan.clone(), mapping: Mapping::Default })]
        );

        // Its mapping shapes its moves, and comes along to the project.
        assert_eq!(run(&mut s, "controller.set", json!({"link": 0, "mapping": "inverted", "global": true})), json!({"mapping": "inverted"}));
        assert!(s.execute("controller.set", &json!({"link": 1, "mapping": "inverted", "global": true})).is_err());
        run(&mut s, "controller.input", json!({"cc": 21, "value": 1.0}));
        assert_eq!(Some(s.project.channels[2].pan), s.project.automation_scale(&pan).map(|scale| scale.units(0.0)));

        // It joins the project as an undo step that leaves the global links alone (undone, it is in
        // neither list until redone), and goes global again.
        assert_eq!(run(&mut s, "controller.global", json!({"link": 0, "global": false})), json!({"link": 0, "global": false}));
        assert_eq!((s.project.controllers.len(), crate::prefs::global_links().len()), (1, 0));
        assert_eq!(s.project.controllers[0].mapping, Mapping::Inverted);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.controllers.len(), crate::prefs::global_links().len()), (0, 0));
        run(&mut s, "edit.redo", json!({}));
        run(&mut s, "controller.global", json!({"link": 0, "global": true}));
        assert_eq!((s.project.controllers.len(), crate::prefs::global_links().len()), (0, 1));
        for bad in [json!({"link": 1, "global": true}), json!({"link": 1, "global": false}), json!({"link": 0})] {
            assert!(s.execute("controller.global", &bad).is_err(), "{bad}");
        }

        // A project without its target skips it without error, and cannot take it.
        run(&mut s, "channel.remove", json!({"channel": 2}));
        assert_eq!(run(&mut s, "controller.input", json!({"cc": 21, "value": 0.0})), json!({"linked": false}));
        assert!(s.execute("controller.global", &json!({"link": 0, "global": false})).is_err());
        assert_eq!(crate::prefs::global_links().len(), 1);
        assert!(s.execute("controller.unlink", &json!({"link": 1, "global": true})).is_err());
        run(&mut s, "controller.unlink", json!({"link": 0, "global": true}));
        assert!(crate::prefs::global_links().is_empty());
    }

    #[test]
    fn global_plugin_parameters_skip_replacements_and_resume_when_the_original_returns() {
        let mut s = Session::default();
        let channel = s.project.channels[0].id;
        let instrument = Target::ChannelParam { channel, param: 0 };
        let effect = Target::EffectParam { insert: 2, slot: 0, param: 0 };
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "reverb"}));
        run(&mut s, "controller.link", json!({"cc": 20, "target": effect}));
        run(&mut s, "controller.global", json!({"global": true, "link": 0}));
        run(&mut s, "controller.learn", json!({"global": true, "target": instrument}));
        run(&mut s, "controller.input", json!({"cc": 21, "value": 0.5}));
        crate::prefs::reload();

        let original = s.project.channels[0].plugin.kind;
        run(&mut s, "file.new", json!({}));
        run(&mut s, "options.midiRemote", json!({"on": true}));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "delay"}));
        s.edit().channels[0].plugin = loopcraft_project::Plugin::new(PluginKind::TripleOsc);
        let values = |s: &Session| (s.project.channels[0].plugin.get(0), s.project.mixer[2].effects[0].plugin.get(0));
        let before = values(&s);
        for (i, cc) in [(0, 20), (1, 21)] {
            assert_eq!(run(&mut s, "controller.input", json!({"cc": cc, "value": 1})), json!({"linked": false}));
            assert!(s.execute("controller.global", &json!({"global": false, "link": i})).is_err());
        }
        assert_eq!(values(&s), before);
        assert!(s.project.controllers.is_empty());

        run(&mut s, "mixer.removeEffect", json!({"insert": 2, "slot": 0}));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "reverb"}));
        s.edit().channels[0].plugin = loopcraft_project::Plugin::new(original);
        for (cc, target) in [(20, effect), (21, instrument)] {
            assert_eq!(run(&mut s, "controller.input", json!({"cc": cc, "value": 1}))["target"], json!(target));
        }
        assert_eq!(values(&s), (original.params()[0].max, PluginKind::Reverb.params()[0].max));
        run(&mut s, "controller.global", json!({"global": false, "link": 0}));
        assert_eq!(s.project.controllers[0].target, Target::EffectParam { insert: 2, slot: 0, param: 0 });
    }

    #[test]
    fn an_unidentified_plugin_parameter_in_preferences_cannot_claim_a_knob_by_index() {
        let mut s = Session::default();
        let target = Target::ChannelParam { channel: s.project.channels[0].id, param: 0 };
        let mut link = json!({"cc": 20, "channel": 0, "target": target});
        run(&mut s, "options.midiRemote", json!({"on": true}));
        for identity in [None, Some(json!([s.project.channels[0].plugin.kind.id(), "absent"]))] {
            if let Some(identity) = identity {
                link["parameter"] = identity;
            }
            run(&mut s, "options.set", json!({"global_links": [link]}));
            assert_eq!(run(&mut s, "controller.input", json!({"cc": 20, "value": 1})), json!({"linked": false}));
            assert!(s.execute("controller.global", &json!({"global": false, "link": 0})).is_err());
            assert_eq!(crate::prefs::global_links().len(), 1);
        }
    }

    #[test]
    fn editing_global_links_from_a_fresh_session_preserves_saved_settings() {
        let mut first = Session::default();
        run(&mut first, "options.set", json!({"midi_remote": true, "theme": "light", "metronome": true}));
        let mut expected = crate::prefs::stored();
        let mut fresh = Session::default();
        assert!(expected.controllers.midi_remote && !fresh.controllers.switches.midi_remote);
        let master = Target::InsertVolume { insert: 0 };
        run(&mut fresh, "controller.link", json!({"global": true, "target": master, "cc": 20}));
        expected.global_links.push(GlobalLink::new(&fresh.project, ControllerLink { channel: 0, cc: 20, target: master, mapping: Mapping::Default }));
        crate::prefs::reload();
        assert_eq!(crate::prefs::stored(), expected);
        assert!(!fresh.controllers.switches.midi_remote);
        run(&mut fresh, "controller.unlink", json!({"global": true, "link": 0}));
        expected.global_links.clear();
        crate::prefs::reload();
        assert_eq!(crate::prefs::stored(), expected);
    }

    #[test]
    fn learning_a_global_link_reports_save_failure_and_keeps_the_link() {
        let mut s = Session::default();
        let path = crate::autosave::data_dir().unwrap().join("prefs.json");
        std::fs::create_dir_all(&path).unwrap();
        let target = Target::InsertVolume { insert: 0 };
        run(&mut s, "controller.learn", json!({"global": true, "target": target}));
        let out = run(&mut s, "controller.input", json!({"cc": 20, "value": 0.5}));
        assert!(out["warning"].as_str().unwrap().contains("not saved"));
        assert_eq!(out["target"], json!(target));
        assert_eq!(crate::prefs::global_links(), [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 20, target, mapping: Mapping::Default })]);
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn promoting_an_imported_plugin_parameter_preserves_both_links_on_error() {
        let mut project = Project::default();
        project.channels[0].plugin = loopcraft_project::Plugin::of_hosted(loopcraft_project::Hosted { uid: 7, ..Default::default() }, true);
        let imported =
            ControllerLink { channel: 0, cc: 20, target: Target::ChannelPluginParam { channel: project.channels[0].id, id: 40 }, mapping: Mapping::Default };
        project.controllers.push(imported.clone());
        project.sanitise();
        let mut s = Session::new(project);
        let master = Target::InsertVolume { insert: 0 };
        run(&mut s, "controller.link", json!({"global": true, "target": master, "cc": 20}));
        let error = s.execute("controller.global", &json!({"global": true, "link": 0})).unwrap_err();
        assert!(error.to_string().contains("a MIDI controller cannot drive"));
        assert_eq!(s.project.controllers, [imported]);
        crate::prefs::reload();
        assert_eq!(
            crate::prefs::global_links(),
            [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 20, target: master, mapping: Mapping::Default })]
        );
    }

    #[test]
    fn global_links_set_with_the_preferences_are_kept_as_controller_link_keeps_them() {
        let mut s = Session::default();
        let volume = |channel: u32| json!({"type": "channel-volume", "channel": channel});
        let link = |channel: u8, cc: u8, target: Value| json!({"channel": channel, "cc": cc, "target": target});
        let links = [
            link(0, 7, volume(1)),
            link(16, 7, volume(2)),
            link(0, 129, volume(2)),
            link(0, 7, volume(3)),
            link(0, 8, volume(3)),
            link(0, 9, json!({"type": "channel-plugin-param", "channel": 1, "id": 0})),
        ];
        run(&mut s, "options.set", json!({"global_links": links}));
        assert_eq!(
            crate::prefs::global_links(),
            [GlobalLink::new(&s.project, ControllerLink { channel: 0, cc: 8, target: Target::ChannelVolume { channel: 3 }, mapping: Mapping::Default })]
        );
    }

    #[test]
    fn headless_program_changes_explain_the_bridge_without_queueing() {
        let mut s = Session::default();
        run(&mut s, "options.set", json!({"midi_output_port": "Keys"}));
        for _ in 0..=MAX_PROGRAM_CHANGES {
            let reply = run(&mut s, "midi.programChange", json!({"program": 19}));
            assert!(reply["warning"].as_str().unwrap().contains("--bridge"));
            assert!(s.controllers.outbox.is_empty());
        }
    }

    #[test]
    fn a_program_change_is_checked_encoded_and_queued_in_order() {
        let mut s = Session::default();
        s.controllers.has_output_host = true;
        run(&mut s, "options.set", json!({"midi_output_port": "Keys"}));
        let sent = run(&mut s, "midi.programChange", json!({"program": 19}));
        assert_eq!((sent["channel"].clone(), sent["msb"].clone()), (json!(0), Value::Null));
        assert_eq!(s.controllers.outbox[0].1.messages(), [vec![0xC0, 19]]);
        assert!(!s.can_undo(), "sending to a device is no undo step");

        // Bank select goes first, MSB then LSB, each on the change's channel; a null byte is left out.
        run(&mut s, "midi.programChange", json!({"channel": 2, "program": 0, "msb": 121, "lsb": 1}));
        run(&mut s, "midi.programChange", json!({"channel": 3, "program": 127, "msb": null, "lsb": 8}));
        let all: Vec<_> = s.controllers.outbox.iter().map(|(_, c)| c.messages()).collect();
        assert_eq!(all, [vec![vec![0xC0, 19]], vec![vec![0xB2, 0, 121], vec![0xB2, 32, 1], vec![0xC2, 0]], vec![vec![0xB3, 32, 8], vec![0xC3, 127]]]);

        // A later change on the same channel follows the bank selection already queued.
        run(&mut s, "midi.programChange", json!({"channel": 2, "program": 5}));
        assert_eq!(s.controllers.outbox.iter().map(|(_, c)| (c.channel, c.program)).collect::<Vec<_>>(), [(0, 19), (2, 0), (3, 127), (2, 5)]);
        assert_eq!(json!(s.controllers)["program"], json!({"channel": 2, "program": 5, "msb": null, "lsb": null}));

        for bad in [
            json!({}),
            json!({"program": 128}),
            json!({"program": -1}),
            json!({"program": 1.5}),
            json!({"program": 1, "channel": 16}),
            json!({"program": 1, "msb": 128}),
            json!({"program": 1, "lsb": "x"}),
        ] {
            assert!(s.execute("midi.programChange", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.controllers.outbox.len(), 4, "a refused one queues nothing");
        let pending = s.controllers.outbox.clone();
        let script = "midi.programChange {\"program\":6}\nmidi.programChange {\"program\":128}";
        assert!(s.execute("script.run", &json!({"text":script})).is_err());
        assert_eq!(s.controllers.outbox, pending, "rollback keeps earlier sends");

        s.controllers.outbox.resize(MAX_PROGRAM_CHANGES, ("Keys".into(), s.controllers.program));
        assert!(s.execute("midi.programChange", &json!({"program": 6})).unwrap_err().to_string().contains("queue is full"));
        assert_eq!(s.controllers.outbox.len(), MAX_PROGRAM_CHANGES);
        assert_eq!(s.controllers.program.program, 5);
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
    fn the_midi_output_switches_reach_the_renderer_at_once() {
        let mut s = Session::default();
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        run(&mut s, "note.add", json!({"channel": 0, "start": 3, "key": 60, "len": 96, "vel": 1.0}));
        run(&mut s, "options.midiOutput", json!({}));
        run(&mut s, "options.midiSync", json!({"on": true}));
        run(&mut s, "transport.play", json!({}));
        let rate = s.with_renderer(|r| r.sample_rate());
        let mut sent = Vec::new();
        s.with_renderer(|r| {
            r.render(&mut vec![0.0; 2 * 4096]);
            r.drain_midi(|o| sent.push((o.at, o.message().to_vec())));
        });
        // From the song's first frame: start and a clock, then the note at its tick (3 of 96 a beat).
        let frame = (3.0 / 96.0 * 0.5 * f64::from(rate)) as u32;
        assert_eq!(sent[..2], [(0, vec![0xFA]), (0, vec![0xF8])]);
        assert!(sent.iter().any(|(at, m)| m == &vec![0x90, 60, 127] && at.abs_diff(frame) <= 1), "{sent:?}");
        // Switched off: the note ends and the devices that follow stop; then nothing.
        run(&mut s, "options.midiOutput", json!({"on": false}));
        run(&mut s, "options.midiSync", json!({"on": false}));
        let mut after = Vec::new();
        s.with_renderer(|r| {
            r.render(&mut vec![0.0; 2 * 4096]);
            r.drain_midi(|o| after.push(o.message().to_vec()));
        });
        assert_eq!(after, [vec![0x80, 60, 0], vec![0xFC]]);
    }

    #[test]
    fn a_patch_queued_before_play_goes_before_the_first_note() {
        let mut s = Session::default();
        s.controllers.has_output_host = true;
        run(&mut s, "note.add", json!({"channel": 0, "start": 0, "key": 60, "len": 96, "vel": 1.0}));
        run(&mut s, "options.set", json!({"midi_output": true, "midi_output_port": "Keys"}));
        run(&mut s, "script.run", json!({"text": "midi.programChange {\"program\":19}\ntransport.play {}"}));
        // What an audio callback of `frames` hands the port.
        let callback = |s: &Session, frames: usize| {
            let mut sent = Vec::new();
            s.with_renderer(|r| {
                r.render(&mut vec![0.0; 2 * frames]);
                r.drain_midi(|o| sent.push(o.message().to_vec()));
            });
            sent
        };
        assert!(callback(&s, 512).is_empty(), "the frontend has still to send the patch");
        s.controllers.outbox.clear();
        s.with_renderer(|r| r.midi_patched());
        assert_eq!(callback(&s, 512), [[0x90, 60, 127]]);
        // While it plays a patch holds nothing up, and a frontend that never sends it does so for a moment only.
        run(&mut s, "midi.programChange", json!({"program": 20}));
        run(&mut s, "transport.stop", json!({}));
        assert_eq!(callback(&s, 512), [[0x80, 60, 0]]);
        run(&mut s, "midi.programChange", json!({"program": 21}));
        run(&mut s, "transport.play", json!({}));
        assert!(callback(&s, 512).is_empty());
        let rate = s.with_renderer(|r| r.sample_rate());
        assert_eq!(callback(&s, (rate / 4.0) as usize), [[0x90, 60, 127]]);
    }

    #[test]
    fn midi_output_preferences_reach_the_renderer_before_it_renders() {
        let mut s = Session::default();
        run(&mut s, "note.add", json!({"channel": 0, "start": 0, "key": 60, "len": 96, "vel": 1.0}));
        run(&mut s, "options.set", json!({"midi_output": true, "midi_sync": true}));
        run(&mut s, "transport.play", json!({}));
        let mut sent = Vec::new();
        s.with_renderer(|r| {
            r.render(&mut vec![0.0; 2 * 512]);
            r.drain_midi(|o| sent.push(o.message().to_vec()));
        });
        run(&mut s, "options.set", json!({"midi_output": false, "midi_sync": false}));
        assert!(sent.contains(&vec![0xFA]) && sent.contains(&vec![0x90, 60, 127]), "{sent:?}");
    }
}
