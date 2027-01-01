//! What keeps the audio callback from waiting and from allocating.
//!
//! **The callback never waits.** [`Callback::fill`] takes the renderer only when it is free, or
//! comes free within the moment a short hold lasts. While something else keeps holding it, the
//! callback fades what it last played to silence and counts the block ([`Load::contended`]); the
//! song picks up where it was, faded back in. So everything else keeps its hold short: no work is
//! done under the lock that can be done before or after it.
//!
//! **A change is made ready before the renderer is held.** Whoever changes the project or the
//! sample rate reads a [`Basis`] (one short hold), has it make what the change needs (no hold:
//! effect chains with their delay lines, scratch buffers, the copy automation writes to, impulse
//! responses), and hands the [`Staged`] result to [`Renderer::install`] (one short hold), which only
//! swaps and gives back what it replaced, to be freed after the renderer is let go.
//!
//! **A warm renderer allocates nothing.** Block scratch is sized when a project is staged, voices
//! reuse the heap of the voices before them, and automation is written into a kept copy of the
//! project. What still gets allocated on the render path is counted ([`Load::allocations`]):
//! scratch that had to grow, an effect chain that was not staged, a note with nothing to reuse.

use std::sync::{Arc, Mutex, TryLockError};

use loopcraft_project::{Bars, Channel, Clip, ClipSource, EffectSlot, Plugin, PluginKind, Project, Target};

use crate::fx::{FxChain, kinds};
use crate::more::Envelope;
use crate::pdc::{Pdc, Plan};
use crate::perform::Lane;
use crate::{Hosts, Impulses, LeadIn, Load, Renderer, SampleBank, Struck, TempoMap, automation_at, automation_before, hosted, sane_rate};

/// The frames per block the scratch is made for at least: what the offline renders and most
/// devices ask for. A device that asks for more has it grow once (and counted).
const MIN_BLOCK: usize = 2048;
/// The most inserts whose scratch is made ahead, and the most spans or slides room is kept for:
/// beyond these (no project a person makes) the scratch grows as it is used, as it always did.
const MAX_READY_INSERTS: usize = 1024;
const MAX_READY: usize = 1 << 16;
/// The frames over which the callback's output fades out when it cannot render, and back in.
const FADE: usize = 64;
/// How often the callback asks again for a renderer that is held before it gives the block up:
/// some tens of microseconds, which outlasts every hold that only reads, sets or swaps. Without
/// it each of those, however short, would cost a block whenever it fell on the callback's start.
const SPINS: usize = 2000;

/// (pattern, local range start and end, local→song shift, performance lane from 1, or 0 for the
/// song's, arrangement clip index, local bounds of the whole placement or launched pass).
pub(crate) type Span = (usize, f64, f64, f64, usize, Option<usize>, std::ops::Range<f64>);
/// (channel, block frame, key to reach, frames it takes, source lane): a slide note a block starts.
pub(crate) type Slide = (usize, usize, f32, f64, usize);

/// The block scratch whose size follows the project: made when a project is staged.
#[derive(Default)]
pub(crate) struct Scratch {
    /// The block of each mixer insert, and its sidechain bus: the sum of the sidechain-only sends into it.
    pub bufs: Vec<[Vec<f32>; 2]>,
    pub keys: Vec<[Vec<f32>; 2]>,
    /// Routing: the inserts in the order they render, and how many sends each still waits for.
    pub order: Vec<usize>,
    pub waiting: Vec<usize>,
    pub spans: Vec<Span>,
    pub slides: Vec<Slide>,
    /// For each channel of the rack, how many layers down the nearest that what it plays waits
    /// on lies ([`crate::deferring`]).
    pub defers: Vec<u8>,
    /// Where the meters go ([`Renderer::peaks`]).
    peaks: Vec<[f32; 2]>,
}

impl Scratch {
    fn new(inserts: usize, block: usize, (spans, slides, channels): (usize, usize, usize)) -> Self {
        let block = if inserts <= MAX_READY_INSERTS { block } else { 0 };
        let sides = || (0..inserts).map(|_| [Vec::with_capacity(block), Vec::with_capacity(block)]).collect();
        Scratch {
            bufs: sides(),
            keys: sides(),
            order: Vec::with_capacity(inserts),
            waiting: Vec::with_capacity(inserts),
            spans: Vec::with_capacity(spans),
            slides: Vec::with_capacity(slides),
            defers: Vec::with_capacity(channels),
            peaks: Vec::with_capacity(inserts),
        }
    }
}

/// The most spans and slides one stretch of playback finds in `project`: a span per clip, and in
/// each the slide notes of its pattern; and the channels of its rack. Rounded up, so that not
/// every new clip or channel asks for new scratch.
fn bounds(project: &Project) -> (usize, usize, usize) {
    let round = |n: usize| n.min(MAX_READY).next_power_of_two();
    let spans = project.clips.len().max(1);
    let slides = project.patterns.iter().map(|p| p.notes.values().flatten().filter(|n| n.slide).count()).max().unwrap_or(0);
    (round(spans), round(spans.saturating_mul(slides)), round(project.channels.len().max(1)))
}

/// The controllers (Peak and Envelope) of `project` that are linked to something, on or off (an
/// automation clip may switch them): each with its mixer track, its slot, the indexes of its base
/// and amount, and what it drives.
fn controllers(project: &Project) -> impl Iterator<Item = (usize, usize, &EffectSlot, (usize, usize), &Target)> {
    let slots = project.mixer.iter().enumerate().flat_map(|(i, insert)| insert.effects.iter().enumerate().map(move |(n, slot)| (i, n, slot)));
    slots.filter_map(|(i, n, slot)| Some((i, n, slot, slot.plugin.kind.controller()?, slot.link.as_ref()?)))
}

/// The channels, mixer and tempo of a project with the automation under the playhead and what
/// its Peak Controllers drive written in (the rest is left empty). It is a copy made when the project is staged and kept warm: a block
/// that plays automation puts the stored values back where the block before wrote, and writes its
/// own over them. That is a pass over the parameters and no allocation, where a copy per block
/// was one per channel and effect.
pub(crate) struct Live {
    pub project: Project,
    /// The copy holds values of the last block's automation.
    moved: bool,
    /// What each controller of the project drives this block (`None`: nothing), worked out before
    /// the copy is put back; made as long as the project has controllers.
    pub driven: Vec<Option<f32>>,
    /// What automation and the controllers send installed plugins this block, in the order they
    /// are read, so that the last for a parameter is what it is left at. Made with room for every
    /// curve and controller that drives one; the render hands it to the plugins ([`hosted::Sent`]).
    pub sent: hosted::Sent,
    /// Whether the transport plays: the curves of the playlist send installed plugins nothing
    /// while it stands, wherever the playhead is (the controllers go on driving them).
    pub playing: bool,
    /// Another copy of the channels, for a project with reversed clips: those of a voice that
    /// plays on from an earlier tick, as automation had them there ([`channel_then`]). The render
    /// takes it for the block.
    pub then: Option<Project>,
}

/// Writes channel `at` of `stored` into its copy `then` as a clip that starts at song position
/// `pos` plays it ([`crate::channel_at`]). What a controller drives (`driven`), and the pitch while
/// its `wheel` is written, stays as it is `now`: where that was then is not known. This allocates nothing.
pub(crate) fn channel_then(then: &mut Project, stored: &Project, (now, driven, wheel): (&[Channel], &[Option<f32>], bool), at: usize, pos: f64) {
    let (Some(channel), Some(stored_channel)) = (then.channels.get_mut(at), stored.channels.get(at)) else { return };
    restore_channel(channel, stored_channel);
    automation_before(stored, pos).for_each(|(target, value)| then.apply_automation(target, value));
    let (Some(channel), Some(now)) = (then.channels.get_mut(at), now.get(at)) else { return };
    if wheel {
        channel.pitch = now.pitch;
    }
    for ((.., target), _) in controllers(stored).zip(driven).filter(|(_, value)| value.is_some()) {
        match *target {
            Target::ChannelPitch { channel: id } if id == now.id => channel.pitch = now.pitch,
            Target::ChannelParam { channel: id, param } if id == now.id => {
                channel.plugin.set(param, now.plugin.get(param));
            }
            _ => {}
        }
    }
}

fn restore_channel(live: &mut Channel, stored: &Channel) {
    (live.volume, live.pan, live.pitch) = (stored.volume, stored.pan, stored.pitch);
    live.settings.copy_numbers(&stored.settings);
    restore_params(&mut live.plugin, &stored.plugin);
}

fn restore_params(live: &mut Plugin, stored: &Plugin) {
    for (i, value) in live.params.iter_mut().enumerate() {
        *value = stored.params.get(i).copied().unwrap_or_else(|| stored.get(i));
    }
}

impl Live {
    /// Sets the pitch of channel `ch` in the copy, over what automation wrote.
    pub fn set_pitch(&mut self, ch: usize, pitch: f32) {
        if let Some(channel) = self.project.channels.get_mut(ch) {
            channel.pitch = pitch;
            self.moved = true;
        }
    }

    /// `None` for a project without automation clips or linked Peak Controllers: it plays as it is stored.
    pub fn of(project: &Project) -> Option<Live> {
        let automated = project.clips.iter().any(|c| matches!(c.source, ClipSource::Automation { .. }));
        (automated || controllers(project).next().is_some()).then(|| {
            let mut copy = Project {
                channels: project.channels.clone(),
                mixer: project.mixer.clone(),
                patterns: Vec::new(),
                tracks: Vec::new(),
                track_groups: Vec::new(),
                clips: Vec::new(),
                automation: Vec::new(),
                markers: Vec::new(),
                info: Default::default(),
                title: String::new(),
                controllers: Vec::new(),
                surface: Vec::new(),
                arrangements: Vec::new(),
                read_in_part: None,
                ..*project
            };
            // A plugin from a file may hold fewer parameters than its kind has, and writing one of
            // the missing allocates the list: every list is made whole here instead.
            let effects = copy.mixer.iter_mut().flat_map(|insert| &mut insert.effects).map(|slot| &mut slot.plugin);
            for plugin in copy.channels.iter_mut().map(|ch| &mut ch.plugin).chain(effects) {
                for missing in plugin.params.len()..plugin.kind.params().len() {
                    plugin.params.push(plugin.get(missing));
                }
            }
            // A curve may be placed on the playlist many times over, and its clips overlap.
            let curves = project.clips.iter().filter_map(|c| match c.source {
                ClipSource::Automation { index } => project.automation.get(index),
                _ => None,
            });
            let sent = curves.map(|curve| &curve.target).chain(controllers(project).map(|(.., target)| target));
            let sent = sent.filter(|target| project.plugin_param(target).is_some()).count();
            let reversed = project.clips.iter().any(Clip::plays_backwards);
            let then = (automated && reversed).then(|| Project { channels: copy.channels.clone(), ..Project::default() });
            Live {
                project: copy,
                then,
                moved: false,
                driven: Vec::with_capacity(controllers(project).count()),
                sent: hosted::Sent::with_capacity(sent),
                playing: true,
            }
        })
    }

    /// Takes over from `old`, the copy of the project before this one, what each controller that is
    /// still there was driven by as the last block left it: whether it is on, its Base and its
    /// Amount ([`Live::automate`] reads them so). Without, the next block would read them as they
    /// are stored, and a controller automation has switched off would drive its target for a block.
    /// Nothing is allocated.
    fn carry(&mut self, old: &Live) {
        for slot in self.project.mixer.iter_mut().flat_map(|insert| &mut insert.effects) {
            let Some((base, amount)) = slot.plugin.kind.controller() else { continue };
            let mut olds = old.project.mixer.iter().flat_map(|insert| &insert.effects);
            let Some(was) = olds.find(|was| was.instance == slot.instance && was.plugin.kind == slot.plugin.kind) else { continue };
            slot.enabled = was.enabled;
            for param in [base, amount] {
                if let (Some(value), Some(was)) = (slot.plugin.params.get_mut(param), was.plugin.params.get(param)) {
                    *value = *was;
                }
            }
            // What the copy holds is not what is stored: the next block puts that back first.
            self.moved = true;
        }
    }

    /// Puts back everything automation can write ([`Project::apply_automation`]) as `stored` has it.
    fn restore(&mut self, stored: &Project) {
        self.project.tempo = stored.tempo;
        for (live, stored) in self.project.channels.iter_mut().zip(&stored.channels) {
            restore_channel(live, stored);
        }
        for (live, stored) in self.project.mixer.iter_mut().zip(&stored.mixer) {
            (live.volume, live.pan) = (stored.volume, stored.pan);
            for (live, stored) in live.sends.iter_mut().zip(&stored.sends) {
                live.level = stored.level;
            }
            for (live, stored) in live.effects.iter_mut().zip(&stored.effects) {
                (live.mix, live.enabled) = (stored.mix, stored.enabled);
                restore_params(&mut live.plugin, &stored.plugin);
            }
        }
    }

    /// Writes into the copy what drives `stored` (the project this is the copy of) as a block
    /// starts: its automation at song position `pos` (`None` while no song plays), then what each
    /// controller makes of the level its chain in `fx` followed (a Peak Controller its sound, an
    /// Envelope Controller its notes) up to the end of the block before. So a controller moves its
    /// target one block after the sound or note that moved it: the block is what it takes for a
    /// level to get from one mixer track to another, whatever the order they render in. Whether it
    /// is on, its Base and its Amount are read as the block before left them in the copy
    /// (automation and the other controllers included), so switching it on or off, or moving its
    /// Base or Amount, takes one block too, whatever drives it and whatever the order of the
    /// controllers in the mixer. Whether anything was written: without, the block reads `stored`
    /// itself.
    pub fn automate(&mut self, stored: &Project, pos: Option<f64>, fx: &[FxChain]) -> bool {
        self.driven.clear();
        for (insert, slot, _, (base, amount), _) in controllers(stored) {
            let level = fx.get(insert).and_then(|chain| chain.level(slot));
            // A controller on a bypassed chain drives nothing, as one switched off.
            let live = self.project.mixer.get(insert).filter(|live| !live.bypass).and_then(|live| live.effects.get(slot)).filter(|live| live.enabled);
            let value = level.zip(live).map(|(level, live)| live.plugin.get(base) + live.plugin.get(amount) * level).filter(|value| value.is_finite());
            if self.driven.len() < self.driven.capacity() {
                self.driven.push(value);
            }
        }
        if std::mem::take(&mut self.moved) {
            self.restore(stored);
        }
        self.sent.clear();
        for (target, value) in pos.into_iter().flat_map(|pos| automation_at(stored, pos)) {
            self.write(stored, target, value, self.playing);
        }
        for (i, (.., target)) in controllers(stored).enumerate() {
            let Some(Some(value)) = self.driven.get(i).copied() else { continue };
            self.write(stored, target, value.clamp(0.0, 1.0), true);
        }
        self.moved
    }

    /// Writes `value` onto `target` in the copy, or notes it for the installed plugin it is a
    /// parameter of when it is `sent` there ([`Live::sent`]).
    fn write(&mut self, stored: &Project, target: &Target, value: f32, sent: bool) {
        match stored.plugin_param(target) {
            Some((uid, id)) => {
                if sent {
                    self.sent.push(uid, hosted::Change { id, at: 0, value });
                }
            }
            None => {
                self.project.apply_automation(target, value);
                self.moved = true;
            }
        }
    }
}

/// What staging a change needs to know of the renderer: read in no time while it is held
/// ([`Renderer::basis`]), used after it is let go.
pub struct Basis {
    project: Arc<Project>,
    /// The project's tempo map: kept by a change that leaves the tempo as it was ([`TempoMap::fits`]).
    tempos: Arc<TempoMap>,
    impulses: Arc<Impulses>,
    /// The files the impulse responses are made from.
    bank: Arc<SampleBank>,
    /// The installed plugins, loaded again by a change of rate ([`Basis::retune`]).
    hosts: Arc<Hosts>,
    rate: f32,
    /// How many inserts the renderer has scratch and effect chains for, the frames per block its
    /// scratch holds, and the spans, slides and channels it has room for.
    inserts: usize,
    block: usize,
    bounds: (usize, usize, usize),
    /// The channels the renderer has room to remember the pitches of ([`crate::Struck`]).
    struck: usize,
}

/// A change made ready for [`Renderer::install`], and afterwards what it replaced.
pub struct Staged {
    /// The project, its copy for automation, its bar map, its tempo map and its notes by start.
    project: Option<(Arc<Project>, Option<Live>, Bars, Arc<TempoMap>, Arc<crate::channel::Onsets>)>,
    /// Per insert: its new effect chain, or one not built where the renderer keeps its own.
    fx: Vec<FxChain>,
    /// The delays that make up for the effects that look ahead, when they are not the ones before.
    pdc: Option<Pdc>,
    scratch: Option<Scratch>,
    /// The sample rate and the impulse responses made for it.
    rate: Option<(f32, Arc<Impulses>)>,
    /// The copies of the installed plugins to play from now on, when they are others: loaded for
    /// the project staged, or at the rate. Taken over, they are named the live ones
    /// ([`hosted::set_live`]), and `live` then holds those named before.
    hosts: Option<Arc<Hosts>>,
    live: Option<Arc<Hosts>>,
    /// The performance lanes, one per playlist track of the project.
    lanes: Option<Vec<Lane>>,
    /// Whether the project has an Envelope Controller, and the ids of its channels in order: the
    /// gates of the channels that are gone are let go of ([`Renderer::enveloping`]), and so is
    /// what is remembered of the pitches they played ([`crate::Struck`]).
    rack: Option<(bool, Vec<u32>)>,
    /// Where each Envelope Controller is now and where it was ([`Basis::moved`]), and the room
    /// [`Renderer::install`] reads their envelopes into before the chains change under them.
    envelopes: (Vec<Moved>, Vec<Envelope>),
    /// Room to remember the pitches of every channel of the rack, when it has more than there was
    /// room for ([`crate::Struck`]); what is remembered moves into it.
    struck: Option<Vec<Struck>>,
    /// What it was made from ([`Renderer::current`]).
    origin: Origin,
}

/// What of the renderer a [`Staged`] was made from: the project, the installed plugins' copies
/// (whose delays its delays are planned with) and the rate, and for a change of rate the impulse
/// responses and sample bank it made the new ones from.
struct Origin {
    project: Arc<Project>,
    hosts: Arc<Hosts>,
    rate: f32,
    responses: Option<(Arc<Impulses>, Arc<SampleBank>)>,
}

/// An Envelope Controller's mixer track and slot in the project staged, and in the one before
/// (`None`: it is new, or a copy).
type Moved = ((usize, usize), Option<(usize, usize)>);

impl Basis {
    /// Finds each Envelope Controller of `project` in the renderer's project by which effect it is
    /// ([`EffectSlot::instance`]), wherever the edit has taken it: another slot, another mixer track.
    fn moved(&self, project: &Project) -> (Vec<Moved>, Vec<Envelope>) {
        fn controllers(project: &Project) -> impl Iterator<Item = ((usize, usize), u64)> + '_ {
            let slots = project.mixer.iter().enumerate().flat_map(|(i, insert)| insert.effects.iter().enumerate().map(move |(n, slot)| ((i, n), slot)));
            slots.filter(|(_, slot)| slot.plugin.kind == PluginKind::EnvelopeController).map(|(at, slot)| (at, slot.instance))
        }
        let mut before: Vec<(Option<(usize, usize)>, u64)> = controllers(&self.project).map(|(at, instance)| (Some(at), instance)).collect();
        let moved: Vec<Moved> = controllers(project)
            .map(|(at, instance)| {
                // Each is found once: a copy that slipped through as the same effect starts afresh.
                let was = before.iter_mut().find(|(was, of)| was.is_some() && *of == instance).and_then(|(was, _)| was.take());
                (at, was)
            })
            .collect();
        let room = Vec::with_capacity(moved.len());
        (moved, room)
    }

    /// Makes `project` ready to play: the effect chains of the inserts whose effects are not the
    /// ones before, the scratch if it needs other sizes, the copy automation writes to. This
    /// allocates and takes its time, so call it while not holding the renderer.
    pub fn stage(&self, project: Arc<Project>) -> Staged {
        self.stage_with(project, None)
    }

    /// [`Basis::stage`], with the copies of its installed plugins `hosts` loaded for it
    /// ([`Hosts::build`]): its delays are planned with what they report, and they are taken over
    /// with it.
    pub fn stage_hosted(&self, project: Arc<Project>, hosts: Arc<Hosts>) -> Staged {
        self.stage_with(project, Some(hosts))
    }

    fn stage_with(&self, project: Arc<Project>, hosts: Option<Arc<Hosts>>) -> Staged {
        let (fx, pdc, scratch) = self.fit(&project, self.rate, hosts.as_deref().unwrap_or(&self.hosts));
        let lanes = Some(vec![Lane::default(); project.tracks.len()]);
        let enveloping = project.mixer.iter().flat_map(|insert| &insert.effects).any(|slot| slot.plugin.kind == PluginKind::EnvelopeController);
        let mut ids: Vec<u32> = project.channels.iter().map(|ch| ch.id).collect();
        ids.sort_unstable();
        let rack = Some((enveloping, ids));
        let envelopes = self.moved(&project);
        // Rounded up as the scratch is, and kept to what no project a person makes goes past.
        let channels = project.channels.len().clamp(1, MAX_READY).next_power_of_two();
        let struck = (channels > self.struck).then(|| Vec::with_capacity(channels));
        // The tempo map is made again only when the tempo or what automates it changed.
        let tempos = if TempoMap::fits(&self.project, &project) { self.tempos.clone() } else { Arc::new(TempoMap::of(&project)) };
        let onsets = Arc::new(crate::channel::Onsets::of(&project));
        let project = Some((project.clone(), Live::of(&project), project.bars(), tempos, onsets));
        Staged { fx, pdc, scratch, rate: None, hosts, live: None, lanes, rack, envelopes, project, struck, origin: self.origin(None) }
    }

    fn origin(&self, responses: Option<(Arc<Impulses>, Arc<SampleBank>)>) -> Origin {
        Origin { project: self.project.clone(), hosts: self.hosts.clone(), rate: self.rate, responses }
    }

    /// Makes the renderer ready for an output at `rate`: every effect chain, the impulse
    /// responses and the installed plugins again if the rate is another. As slow as [`Basis::stage`], and more so.
    pub fn retune(&self, rate: f32) -> Staged {
        let rate = sane_rate(rate);
        // The installed plugins are loaded again at the new rate, in the state they have now, to
        // play from the first block at it; first, so the delays are planned with what they report.
        let hosts = (self.hosts.rate() != rate).then(|| Arc::new(Hosts::build(&self.project, rate, &self.hosts)));
        let (fx, pdc, scratch) = self.fit(&self.project, rate, hosts.as_deref().unwrap_or(&self.hosts));
        let impulses =
            if self.impulses.rate() == rate { self.impulses.clone() } else { Arc::new(Impulses::build(&self.project, &self.bank, rate, &self.impulses)) };
        let envelopes = self.moved(&self.project);
        let origin = self.origin(Some((self.impulses.clone(), self.bank.clone())));
        Staged { fx, pdc, scratch, rate: Some((rate, impulses)), hosts, live: None, project: None, lanes: None, rack: None, envelopes, struck: None, origin }
    }

    /// The effect chains, delays and scratch `project` plays with at `rate`, its installed
    /// plugins the copies `hosts`.
    fn fit(&self, project: &Project, rate: f32, hosts: &Hosts) -> (Vec<FxChain>, Option<Pdc>, Option<Scratch>) {
        let inserts = project.mixer.len().max(1);
        fn effects(project: &Project, insert: usize) -> &[EffectSlot] {
            project.mixer.get(insert).map_or(&[], |insert| &insert.effects)
        }
        let chain = |i: usize| {
            let (now, before) = (effects(project, i), effects(&self.project, i));
            // The renderer's chain keeps its memory while it is still the right one. (Its Envelope
            // Controllers are put where they have moved to whatever the chain: [`Renderer::install`].)
            let kept = rate == self.rate && i < self.inserts && kinds(now).eq(kinds(before));
            if kept { FxChain::default() } else { FxChain::new(now, rate) }
        };
        let bounds = bounds(project);
        let grown = inserts != self.inserts || bounds.0 > self.bounds.0 || bounds.1 > self.bounds.1 || bounds.2 > self.bounds.2;
        // The delays keep what they hold while they are the same ones: a change of any effect's
        // delay, of the routing between delayed tracks or of the rate makes them anew, empty.
        let plan = Plan::of(project, rate, hosts);
        let delays = (self.inserts == 0 || rate != self.rate || plan != Plan::of(&self.project, self.rate, &self.hosts)).then(|| Pdc::new(&plan));
        ((0..inserts).map(chain).collect(), delays, grown.then(|| Scratch::new(inserts, self.block, bounds)))
    }
}

/// What the interface shows of the renderer, copied out in one short hold ([`Renderer::snapshot`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub playing: bool,
    /// The playhead in ticks.
    pub tick: f64,
    pub lead: LeadIn,
    /// Post-fader block peak per mixer insert (left, right).
    pub peaks: Vec<[f32; 2]>,
    /// The last block of the master output, mono, thinned to about 128 points.
    pub scope: Vec<f32>,
    pub load: Load,
    pub voices: usize,
    pub sample_rate: f32,
    /// The spectrum analysers the interface shows, as (insert, slot, levels): it lists the ones it
    /// wants, and each is given what [`Renderer::spectrum`] has for it (nothing when the slot
    /// holds no analyser).
    pub spectra: Vec<(usize, usize, Vec<f32>)>,
    /// Whether the song plays as it is performed, and its lanes, one per playlist track.
    pub performing: bool,
    pub lanes: Vec<Lane>,
}

impl Renderer {
    /// See [`Basis`].
    pub fn basis(&self) -> Basis {
        Basis {
            project: self.project.clone(),
            tempos: self.tempos.clone(),
            impulses: self.impulses.clone(),
            bank: self.bank.clone(),
            hosts: self.hosts.clone(),
            rate: self.sample_rate,
            inserts: self.mix.bufs.len(),
            block: self.mix.bufs.first().map_or(0, |sides| sides[0].capacity()).max(MIN_BLOCK),
            bounds: (self.mix.spans.capacity(), self.mix.slides.capacity(), self.mix.defers.capacity()),
            struck: self.struck.capacity(),
        }
    }

    /// Whether `staged` was made from what the renderer has now. Something else that swapped in
    /// meanwhile (another project, plugin copies that report other delays, another rate) makes
    /// it the wrong change to install: a caller that let go of the renderer to stage stages again
    /// ([`Renderer::basis`]) when this says no, as it holds the renderer to install.
    pub fn current(&self, staged: &Staged) -> bool {
        let Origin { project, hosts, rate, responses } = &staged.origin;
        let made = responses.as_ref().is_none_or(|(impulses, bank)| Arc::ptr_eq(impulses, &self.impulses) && Arc::ptr_eq(bank, &self.bank));
        Arc::ptr_eq(project, &self.project) && Arc::ptr_eq(hosts, &self.hosts) && rate.to_bits() == self.sample_rate.to_bits() && made
    }

    /// Swaps `staged` in and answers with what it replaced, for the caller to drop after it has
    /// let go of the renderer. Nothing is allocated or freed here. Setting the sample rate ends
    /// the sounding notes: their pitch is bound to the old one. Audio clips go on mid-way.
    #[must_use = "drop what was replaced after letting go of the renderer"]
    pub fn install(&mut self, mut staged: Staged) -> Staged {
        if let Some((rate, impulses)) = &mut staged.rate {
            // The frames a hosted plugin is told go on from the same time, counted at a new rate;
            // at the same one (the device opened again) they go on as they were.
            if self.sample_rate.to_bits() != rate.to_bits() {
                self.clock_frames = (self.secs * f64::from(*rate)).round() as i64;
            }
            self.sample_rate = *rate;
            std::mem::swap(&mut self.impulses, impulses);
            self.retain_voices(|_| false);
            self.carried.clear();
            // The audio clips under the playhead start again from where it is, as after a seek.
            self.seeked = true;
            // What waited to start was timed at the old rate: it goes with them.
            self.waiting.clear();
            self.handoffs.clear();
            // What the Envelope Controllers heard of those notes ends with them.
            self.gates.clear();
            // An output opened: the live input goes on from now, not from when the last one went.
            self.monitor.restart();
        }
        // Where each Envelope Controller stands, read before the chains change under it.
        let (moved, envelopes) = &mut staged.envelopes;
        envelopes.clear();
        for (_, was) in moved.iter() {
            let envelope = was.and_then(|(insert, slot)| self.fx.get_mut(insert)?.envelope(slot).copied()).unwrap_or_default();
            if envelopes.len() < envelopes.capacity() {
                envelopes.push(envelope);
            }
        }
        if let Some((project, live, bars, tempos, onsets)) = &mut staged.project {
            // The same project again (a command that changed nothing) keeps the copy as the last
            // block left it; another takes over what drove its controllers there.
            if !Arc::ptr_eq(&self.project, project) || self.live.is_none() {
                if let (Some(new), Some(old)) = (live.as_mut(), self.live.as_ref()) {
                    new.carry(old);
                }
                std::mem::swap(&mut self.live, live);
            }
            std::mem::swap(&mut self.project, project);
            std::mem::swap(&mut self.bars, bars);
            std::mem::swap(&mut self.tempos, tempos);
            std::mem::swap(&mut self.onsets, onsets);
            // A rack edit moves channels: each voice follows its own, and one whose channel is gone ends.
            let (channels, spare) = (&self.project.channels, &mut self.spare);
            self.voices.retain_mut(|v| match channels.iter().position(|ch| ch.id == v.channel_id) {
                Some(index) => {
                    v.channel = index;
                    true
                }
                None => {
                    v.reclaim(spare);
                    false
                }
            });
            // A key held on a channel that is gone can never come up: what it played elsewhere
            // (a layer's children) is let go now.
            let project = self.project.clone();
            self.let_go(|held| held.is_some_and(|key| !project.channels.iter().any(|ch| ch.id == key.channel)));
        }
        // The plugins' new copies, with the project (and rate) they were loaded for: the ones
        // played from now on, and the live ones.
        if let Some(hosts) = &mut staged.hosts {
            std::mem::swap(&mut self.hosts, hosts);
            self.rehost(hosts);
            staged.live = hosted::set_live(&self.hosts);
        }
        // The notes the Envelope Controllers hear are kept only while there is one, and those of
        // a channel that is gone are heard no more.
        if let Some((enveloping, ids)) = &staged.rack {
            self.enveloping = *enveloping;
            self.gates.retain(|g| *enveloping && ids.binary_search(&g.id).is_ok());
            // Nor does a channel that is gone keep room in what is remembered of pitches.
            self.struck.retain(|s| ids.binary_search(&s.channel).is_ok());
        }
        if let Some(lanes) = &mut staged.lanes {
            // What a lane plays or waits for carries over, while that clip is still on its track.
            let on = |track: usize, clip: usize| self.project.clips.get(clip).is_some_and(|c| c.track == track);
            for (track, (new, old)) in lanes.iter_mut().zip(&self.perform.lanes).enumerate() {
                let playing = old.playing.filter(|play| on(track, play.clip));
                *new = Lane { playing, ..Lane::default() };
                new.wait_for(old.waits().filter(|queued| queued.clip.is_none_or(|clip| on(track, clip))));
            }
            std::mem::swap(&mut self.perform.lanes, lanes);
        }
        for (new, own) in staged.fx.iter_mut().zip(&mut self.fx).filter(|(new, _)| !new.built()) {
            std::mem::swap(new, own);
        }
        std::mem::swap(&mut self.fx, &mut staged.fx);
        // Each Envelope Controller stands where it stood, wherever it has moved; a new one at rest.
        for (((insert, slot), _), envelope) in moved.iter().zip(envelopes.iter()) {
            if let Some(at) = self.fx.get_mut(*insert).and_then(|chain| chain.envelope(*slot)) {
                *at = *envelope;
            }
        }
        if let Some(pdc) = &mut staged.pdc {
            std::mem::swap(&mut self.pdc, pdc);
        }
        // (The room made is for more than the renderer remembers, so moving it in allocates nothing.)
        if let Some(struck) = staged.struck.as_mut().filter(|room| room.capacity() >= self.struck.len()) {
            struck.clear();
            struck.append(&mut self.struck);
            std::mem::swap(&mut self.struck, struck);
        }
        if let Some(scratch) = &mut staged.scratch {
            std::mem::swap(&mut self.mix, scratch);
            // The meters move over with what they read.
            std::mem::swap(&mut self.peaks, &mut self.mix.peaks);
            let inserts = self.mix.bufs.len();
            self.peaks.extend(self.mix.peaks.iter().take(inserts));
            self.peaks.resize(inserts, [0.0; 2]);
        }
        staged
    }

    /// The capacity of everything a block writes to: it stands still while nothing is allocated.
    pub(crate) fn held(&self) -> usize {
        let sides = |bufs: &[[Vec<f32>; 2]]| bufs.iter().flatten().map(Vec::capacity).sum::<usize>();
        let mix = &self.mix;
        let scratch = [&mix.bufs, &mix.keys].map(|bufs| sides(bufs) + bufs.capacity()).iter().sum::<usize>()
            + mix.order.capacity()
            + mix.waiting.capacity()
            + mix.spans.capacity()
            + mix.slides.capacity()
            + mix.defers.capacity();
        let notes = self.voices.capacity()
            + self.carried.capacity()
            + self.events.capacity()
            + self.chord.capacity()
            + self.clicks.capacity()
            + self.gates.capacity()
            + self.handoffs.capacity()
            + self.waiting.capacity()
            + self.later.capacity()
            + self.struck.capacity();
        scratch + notes + self.fx.capacity() + self.peaks.capacity() + self.scope.capacity()
    }

    /// Forgets the meters' peaks: they are kept by mixer track place, and the tracks were renumbered.
    pub fn forget_peaks(&mut self) {
        self.peaks.iter_mut().chain(self.held.iter_mut()).for_each(|peak| *peak = [0.0; 2]);
    }

    /// Copies what the interface shows into `into`, which allocates nothing once its meters, its
    /// scope and the spectra it asks for have their size: keep one and pass it every frame.
    pub fn snapshot(&mut self, into: &mut Snapshot) {
        (into.playing, into.tick, into.lead) = (self.playing, self.pos, self.leading());
        (into.load, into.voices, into.sample_rate) = (self.load, self.voices.len(), self.sample_rate);
        // The meters show the loudest since they were last read, which starts them again.
        into.peaks.clone_from(&self.held);
        self.held.iter_mut().for_each(|held| *held = [0.0; 2]);
        into.scope.clone_from(&self.scope);
        into.performing = self.performing();
        into.lanes.clone_from(&self.perform.lanes);
        for (insert, slot, levels) in &mut into.spectra {
            levels.clear();
            levels.extend_from_slice(self.spectrum(*insert, *slot).unwrap_or(&[]));
        }
    }
}

/// What an audio callback plays: the renderer's next block or, while something else holds the
/// renderer, a fade from the last frame it played down to silence. Each output keeps one.
#[derive(Default)]
pub struct Callback {
    last: [f32; 2],
    /// The block before was not rendered: the next one that is fades in.
    missed: bool,
    /// Blocks not rendered that the renderer has not been told of yet.
    contended: u32,
}

impl Callback {
    /// Fills interleaved stereo `out` and never waits longer than `SPINS` tries. `clock` reads the host's clock in seconds
    /// (the engine has none), for the load the renderer reports.
    pub fn fill(&mut self, renderer: &Mutex<Renderer>, out: &mut [f32], clock: impl FnMut() -> f64) {
        self.fill_with_midi(renderer, out, clock, |_| true);
    }

    /// As [`Callback::fill`], and hands `midi` what the MIDI output is to send, each `at` frames
    /// into `out` ([`Renderer::hand_midi`], which says what `midi` answers), under the same hold of the renderer: nothing is
    /// left for anyone else to send. A block that is not rendered sends nothing.
    pub fn fill_with_midi(
        &mut self,
        renderer: &Mutex<Renderer>,
        out: &mut [f32],
        mut clock: impl FnMut() -> f64,
        midi: impl FnMut(&crate::midiout::Outgoing) -> bool,
    ) {
        let started = clock();
        let mut spins = 0;
        let free = loop {
            match renderer.try_lock() {
                Ok(renderer) => break Some(renderer),
                // A panic elsewhere costs at most a glitched block: the renderer has no invariants to break.
                Err(TryLockError::Poisoned(poisoned)) => break Some(poisoned.into_inner()),
                Err(TryLockError::WouldBlock) if spins < SPINS => {
                    spins += 1;
                    std::hint::spin_loop();
                }
                Err(TryLockError::WouldBlock) => break None,
            }
        };
        let frames = out.len() / 2;
        // A block shorter than the fade is all the fade there is: it still ends where it should.
        let ramp = |i: usize| (i as f32 / FADE.min(frames).max(1) as f32).min(1.0);
        match free {
            Some(mut renderer) => {
                renderer.render(out);
                renderer.load.contended = renderer.load.contended.saturating_add(std::mem::take(&mut self.contended));
                renderer.took(clock() - started, frames);
                renderer.hand_midi(midi);
                drop(renderer);
                if std::mem::take(&mut self.missed) {
                    for (i, frame) in out.as_chunks_mut::<2>().0.iter_mut().take(FADE).enumerate() {
                        frame.iter_mut().for_each(|s| *s *= ramp(i));
                    }
                }
            }
            None => {
                self.contended = self.contended.saturating_add(1);
                self.missed = true;
                // A straight line down from the last frame played: no step to click on.
                for (i, frame) in out.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                    for (s, last) in frame.iter_mut().zip(self.last) {
                        *s = last * (1.0 - ramp(i + 1));
                    }
                }
            }
        }
        if let Some(frame) = out.as_chunks::<2>().0.iter().last() {
            self.last = [frame[0], frame[1]].map(|s| if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 });
        }
    }
}
