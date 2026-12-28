//! Mixer routing: whether an insert feeds the master, and its sends into other inserts. A send
//! that would feed an insert back into itself, however indirectly, is refused. Also what is done to
//! a mixer track as a whole (moved, added, deleted, copied, saved to a file) and to the effects in
//! its slots. Inserts are addressed by index, so whatever moves them renumbers everything that
//! names one ([`renumber`]).

use loopcraft_project::{ClipSource, EffectSlot, Insert, Plugin, PluginKind, Project, Send, Target};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{
    Command, MAX_EFFECTS, cmd, describe, flag, index, insert_mut, missing, need, need_index, no_history, parse_target, path_of, plugin_kind,
};
use crate::{Error, Result, Session};

pub use loopcraft_project::MAX_INSERTS;
/// File extension of a saved mixer track state (JSON inside).
pub const MIXER_STATE_EXTENSION: &str = "loopmix";

/// How wide the mixer draws its strips; `large` also gives the meters the room of the name plate.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MixerLayout {
    #[default]
    Compact,
    Wide,
    Large,
}

pub const COMMANDS: &[Command] = &[
    cmd("mixer.route", "Route to master", "", "", "insert?, to_master", mixer_route),
    cmd("mixer.moveEffect", "Move effect", "", "", "insert?, slot, to (slot index)", move_effect),
    cmd("mixer.reset", "Reset mixer track", "", "", "insert?", reset_track),
    cmd("mixer.send", "Send to mixer track", "", "", "insert?, to, level (0–1; 0 removes the send)", mixer_send),
    cmd("mixer.routeTo", "Route to this track only", "", "", "insert?, to (0 is the master)", route_to),
    cmd(
        "mixer.sidechain",
        "Sidechain to mixer track",
        "",
        "",
        "insert? (or its older name, from), to, on? (toggles when left out; makes the send at level 1 if missing)",
        mixer_sidechain,
    ),
    cmd("mixer.soloOnly", "Solo this mixer track alone", "", "", "insert? (already the only solo: the solo goes)", solo_only),
    cmd(
        "mixer.soloRouted",
        "Solo with its routing",
        "",
        "Alt+S",
        "insert? (solos it and every track that sends into it or that it sends into, however indirectly; already so: the solo goes)",
        solo_routed,
    ),
    cmd("mixer.moveInsert", "Move mixer track", "", "", "insert?, to (index; the master stays first)", move_insert),
    cmd("mixer.addInsert", "Add mixer track", "", "", "after? (index; at the end when omitted)", add_insert),
    cmd(
        "mixer.removeInsert",
        "Delete mixer track",
        "",
        "",
        "insert? (its channels go to the master; sends to it, its automation clips and its controller links go)",
        remove_insert,
    ),
    cmd(
        "mixer.trimUnused",
        "Trim unused mixer tracks",
        "",
        "",
        "with_effects? (true: tracks with effects but nothing playing into them go too; the master always stays)",
        trim_unused,
    ),
    cmd(
        "mixer.duplicate",
        "Copy mixer track state",
        "",
        "",
        "insert?, to (takes the name, colour, level, pan, polarity, width and effects; keeps its own routing)",
        duplicate,
    ),
    no_history(cmd(
        "mixer.saveState",
        "Save mixer track state…",
        "",
        "",
        "insert?, path (.loopmix: name, colour, level, pan, polarity, width and effects)",
        save_state,
    )),
    cmd("mixer.loadState", "Load mixer track state…", "", "", "insert?, path (.loopmix; the track keeps its own routing)", load_state),
    cmd("mixer.replaceEffect", "Replace effect", "", "", "insert?, slot, kind (plugin id; the slot keeps its mix and switches)", replace_effect),
    no_history(cmd("mixer.copyEffect", "Copy effect", "", "", "insert?, slot", copy_effect)),
    cmd("mixer.pasteEffect", "Paste effect", "", "", "insert?, slot? (replaces that slot; a new slot at the end when omitted)", paste_effect),
    cmd(
        "mixer.linkEffect",
        "Link controller",
        "",
        "",
        "insert?, slot (a Peak or Envelope Controller), target? (as automation.add takes it; the last tweaked parameter when omitted), learn? (true: the next parameter that is tweaked; false: stops waiting), clear? (true: the link goes)",
        link_effect,
    ),
    no_history(cmd("mixer.layout", "Mixer layout", "", "", "layout? (compact|wide|large; the next one when omitted)", layout)),
];

/// The source insert of a routing command: any insert but the master, which is the output.
fn source(s: &Session, p: &Value, key: &str) -> Result<usize> {
    match index(p, key, s.insert)? {
        0 => Err(Error::BadParam("the master is the output: it has no route or sends".into())),
        i => Ok(i),
    }
}

fn set_to_master(s: &mut Session, p: &Value, on: bool) -> Result<Value> {
    source(s, p, "insert")?;
    insert_mut(s, p)?.to_master = on;
    Ok(json!({"to_master": on}))
}

fn mixer_route(s: &mut Session, p: &Value) -> Result<Value> {
    let on = flag(p, "to_master")?.ok_or_else(|| Error::BadParam("'to_master' (true or false) is required".into()))?;
    set_to_master(s, p, on)
}

/// The inserts a signal passes from `from` to reach `goal` over the sends, both ends included.
fn path(mixer: &[Insert], from: usize, goal: usize) -> Option<Vec<usize>> {
    // Breadth-first; `via[i]` is the insert that led to `i`.
    let mut via = vec![usize::MAX; mixer.len()];
    let mut queue = vec![from];
    let mut at = 0;
    while let Some(&i) = queue.get(at) {
        at += 1;
        if i == goal {
            let mut route = vec![i];
            while let Some(&last) = route.last().filter(|&&last| last != from) {
                route.push(*via.get(last)?);
            }
            route.reverse();
            return Some(route);
        }
        for send in mixer.get(i).map_or(&[][..], |ins| &ins.sends) {
            if let Some(v) = via.get_mut(send.to).filter(|v| **v == usize::MAX && send.to != from) {
                *v = i;
                queue.push(send.to);
            }
        }
    }
    None
}

/// Changes `from`'s send to `to`, starting from the one that is there (a full-level audio send
/// when there is none); a level of zero removes it.
fn set_send(s: &mut Session, from: usize, to: usize, change: impl FnOnce(&mut Send)) -> Result<Value> {
    let mixer = &s.project.mixer;
    if to >= mixer.len() {
        return Err(missing("mixer track", to));
    }
    if to == from {
        return Err(Error::BadParam(format!("mixer track {from} can't send to itself")));
    }
    let mut send = mixer.get(from).and_then(|ins| ins.sends.iter().find(|send| send.to == to)).cloned().unwrap_or(Send { to, level: 1.0, sidechain: false });
    change(&mut send);
    if send.level > 0.0
        && let Some(back) = path(mixer, to, from)
    {
        let names: Vec<_> = std::iter::once(from).chain(back).map(|i| i.to_string()).collect();
        return Err(Error::BadParam(format!("sending mixer track {from} to {to} would make a feedback loop: {}", names.join(" > "))));
    }
    let sends = &mut s.edit().mixer.get_mut(from).ok_or_else(|| missing("mixer track", from))?.sends;
    let set = json!({"level": send.level, "sidechain": send.sidechain});
    match sends.iter_mut().find(|old| old.to == to) {
        Some(old) => *old = send,
        None => sends.push(send),
    }
    keep_sends(s, from, |send| send.level > 0.0);
    Ok(set)
}

/// Drops the sends of insert `at` that `keep` turns away (it may change the ones it keeps). What
/// drove the level of a send that goes, goes with it; what drives another names it by the track
/// it goes to, whatever its place among the sends becomes.
fn keep_sends(s: &mut Session, at: usize, keep: impl FnMut(&mut Send) -> bool) {
    let Some(mut kept) = s.project.mixer.get(at).map(|ins| ins.sends.clone()).filter(|sends| !sends.is_empty()) else { return };
    kept.retain_mut(keep);
    if s.project.mixer.get(at).is_some_and(|ins| ins.sends == kept) {
        return;
    }
    let goes: Vec<usize> = kept.iter().map(|send| send.to).collect();
    if let Some(ins) = s.edit().mixer.get_mut(at) {
        ins.sends = kept;
    }
    retarget(s, |target| !matches!(target, Target::SendLevel { insert, to } if *insert == at && !goes.contains(to)));
}

fn mixer_send(s: &mut Session, p: &Value) -> Result<Value> {
    let from = source(s, p, "insert")?;
    need(p, "to")?;
    let to = index(p, "to", 0)?;
    let level = need(p, "level")?.clamp(0.0, 1.0) as f32;
    if to == 0 {
        // A send to the master is the master route.
        return set_to_master(s, p, level > 0.0);
    }
    set_send(s, from, to, |send| send.level = level)
}

/// Leaves `to` as the insert's only destination: the master route and every other send go.
fn route_to(s: &mut Session, p: &Value) -> Result<Value> {
    let from = source(s, p, "insert")?;
    need(p, "to")?;
    let to = index(p, "to", 0)?;
    if to > 0 {
        set_send(s, from, to, |send| *send = Send { to, level: 1.0, sidechain: false })?;
    }
    insert_mut(s, p)?.to_master = to == 0;
    keep_sends(s, from, |send| send.to == to);
    Ok(json!({"to": to}))
}

/// Switches whether `insert`'s send to `to` feeds the sidechain bus there instead of the audio.
fn mixer_sidechain(s: &mut Session, p: &Value) -> Result<Value> {
    // The source is `insert`, as in the other routing commands; `from` is what it was called first.
    let from = source(s, p, if p.get("insert").is_some() { "insert" } else { "from" })?;
    need(p, "to")?;
    let to = index(p, "to", 0)?;
    if to == 0 {
        return Err(Error::BadParam("the master has no sidechain input".into()));
    }
    let on = flag(p, "on")?;
    set_send(s, from, to, |send| {
        send.sidechain = on.unwrap_or(!send.sidechain);
        // A send a file left at no level would be removed again: connect it.
        if send.level.is_nan() || send.level <= 0.0 {
            send.level = 1.0;
        }
    })
}

/// Effects run top to bottom, so order is part of the sound. Automation clips and controller
/// links of the insert's effects follow them to their new slots.
fn move_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, to) = (need_index(p, "slot")?, need(p, "to")? as usize);
    let at = index(p, "insert", s.insert)?;
    let effects = &mut insert_mut(s, p)?.effects;
    if from >= effects.len() {
        return Err(missing("effect slot", from));
    }
    let slot = effects.remove(from);
    let to = to.min(effects.len());
    effects.insert(to, slot);
    let mut order: Vec<usize> = (0..effects.len()).collect();
    order.remove(from);
    order.insert(to, from);
    reslot(s, at, |slot| order.iter().position(|old| *old == slot));
    Ok(serde_json::json!({"slot": to}))
}

/// The insert and slot inside a target that names an effect.
fn target_effect(target: &mut Target) -> Option<(&mut usize, &mut usize)> {
    match target {
        Target::EffectMix { insert, slot }
        | Target::EffectParam { insert, slot, .. }
        | Target::EffectEnabled { insert, slot }
        | Target::EffectPluginParam { insert, slot, .. } => Some((insert, slot)),
        _ => None,
    }
}

/// Renumbers the effect slots of insert `at` in everything that names one: `to` says where a slot
/// went, `None` that its effect is gone, and what named it with it.
pub(crate) fn reslot(s: &mut Session, at: usize, to: impl Fn(usize) -> Option<usize>) {
    retarget(s, |target| match target_effect(target) {
        Some((insert, slot)) if *insert == at => to(*slot).map(|new| *slot = new).is_some(),
        _ => true,
    });
}

/// The effect in `slot` of insert `at` is of kind `now` where it was of kind `was`: what drove a
/// parameter of the old one drives the parameter of that id of the new one, or goes. What drove
/// a parameter of an installed plugin goes whatever takes its place: the parameters it names
/// were that plugin's own.
fn rekind(s: &mut Session, at: (usize, usize), was: PluginKind, now: PluginKind) {
    retarget(s, |target| match target {
        Target::EffectParam { insert, slot, param } if (*insert, *slot) == at => {
            was.params().get(*param).and_then(|d| now.param_index(d.id)).map(|new| *param = new).is_some()
        }
        Target::EffectPluginParam { insert, slot, .. } => (*insert, *slot) != at,
        _ => true,
    });
}

/// The effect slot `slot` of the addressed insert.
fn slot_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut EffectSlot> {
    let i = need_index(p, "slot")?;
    insert_mut(s, p)?.effects.get_mut(i).ok_or_else(|| missing("effect slot", i))
}

/// The addressed slot, as (insert, slot).
fn slot_at(s: &Session, p: &Value) -> Result<(usize, usize)> {
    Ok((index(p, "insert", s.insert)?, need_index(p, "slot")?))
}

fn replace_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let (kind, at) = (plugin_kind(p, false)?, slot_at(s, p)?);
    let slot = slot_mut(s, p)?;
    // (What a Peak Controller drove was its own: the effect that takes its slot drives nothing.)
    let mut new = EffectSlot { plugin: Plugin::new(kind), link: None, ..slot.clone() };
    new.renew();
    let was = std::mem::replace(slot, new).plugin.kind;
    rekind(s, at, was, kind);
    Ok(Value::Null)
}

pub(super) struct CopiedEffect {
    effect: EffectSlot,
    // The clipboard survives edits and undo. Resolve the effect's current slot on each paste.
    target_instance: Option<u64>,
}

fn copy_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, slot) = (index(p, "insert", s.insert)?, need_index(p, "slot")?);
    let fx = s.project.mixer.get(i).ok_or_else(|| missing("mixer track", i))?.effects.get(slot).ok_or_else(|| missing("effect slot", slot))?;
    let kind = fx.plugin.kind.id();
    let mut effect = fx.clone();
    let unkept = crate::hosting::copied(s, &mut effect.plugin, "copy");
    let target_instance = effect.link.as_mut().and_then(target_effect).and_then(|(i, n)| s.project.mixer.get(*i)?.effects.get(*n)).map(|fx| fx.instance);
    s.effect_clip = Some(CopiedEffect { effect, target_instance });
    Ok(crate::with_warnings(json!({"kind": kind}), unkept.into_iter().collect()))
}

fn paste_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let copied = s.effect_clip.as_ref().ok_or_else(|| Error::BadParam("no effect has been copied (mixer.copyEffect)".into()))?;
    let replacing = p.get("slot").is_some_and(|slot| !slot.is_null()).then(|| slot_at(s, p)).transpose()?;
    let mut fx = copied.effect.clone();
    fx.link = fx.link.and_then(|mut target| {
        if let Some((insert, slot)) = target_effect(&mut target) {
            let instance = copied.target_instance?;
            let at = s.project.mixer.iter().enumerate().find_map(|(i, track)| {
                let n = track.effects.iter().position(|effect| effect.instance == instance)?;
                Some((i, n))
            })?;
            if Some(at) == replacing {
                return None;
            }
            (*insert, *slot) = at;
        }
        s.project.can_link(&target).then_some(target)
    });
    // A paste is an effect of its own, not the one it was copied from.
    fx.renew();
    if let Some(at) = replacing {
        let kind = fx.plugin.kind;
        let was = std::mem::replace(slot_mut(s, p)?, fx).plugin.kind;
        rekind(s, at, was, kind);
        return Ok(json!({"slot": at.1}));
    }
    let effects = &mut insert_mut(s, p)?.effects;
    if effects.len() >= MAX_EFFECTS {
        return Err(Error::BadParam(format!("a mixer track holds at most {MAX_EFFECTS} effects")));
    }
    effects.push(fx);
    Ok(json!({"slot": effects.len() - 1}))
}

/// The addressed insert, which must be there and not be the master: the master is not moved,
/// deleted or soloed.
fn track(s: &Session, p: &Value) -> Result<usize> {
    match index(p, "insert", s.insert)? {
        0 => Err(Error::BadParam("the master stays as it is: it can't be moved, deleted or soloed".into())),
        i if i >= s.project.mixer.len() => Err(missing("mixer track", i)),
        i => Ok(i),
    }
}

fn solo_only(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track(s, p)?;
    solo_set(s, |n| n == i)
}

/// Solos the tracks `on` picks and no others, or, when exactly those are soloed already, ends the solo.
fn solo_set(s: &mut Session, on: impl Fn(usize) -> bool) -> Result<Value> {
    let alone = s.project.mixer.iter().enumerate().skip(1).all(|(n, ins)| ins.solo == on(n));
    for (n, ins) in s.edit().mixer.iter_mut().enumerate() {
        ins.solo = !alone && n > 0 && on(n);
    }
    Ok(json!({"solo": !alone}))
}

fn solo_routed(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track(s, p)?;
    let on = routed(&s.project.mixer, i);
    solo_set(s, |n| on.get(n).copied().unwrap_or(false))
}

/// Insert `i` and every insert whose audio reaches it, or that its audio reaches, over the sends,
/// however indirectly. A sidechain send links too: a silenced key would change what its effect does.
fn routed(mixer: &[Insert], i: usize) -> Vec<bool> {
    let feeds = |from: usize, to: usize| mixer.get(from).is_some_and(|ins| ins.sends.iter().any(|send| send.to == to && send.level > 0.0));
    let mut on: Vec<bool> = (0..mixer.len()).map(|n| n == i).collect();
    for downstream in [true, false] {
        let mut queue = vec![i];
        while let Some(at) = queue.pop() {
            for n in 1..mixer.len() {
                let linked = if downstream { feeds(at, n) } else { feeds(n, at) };
                if let Some(seen) = on.get_mut(n).filter(|seen| linked && !**seen) {
                    *seen = true;
                    queue.push(n);
                }
            }
        }
    }
    on
}

/// The insert index inside `target`, when it names one.
fn target_insert(target: &mut Target) -> Option<&mut usize> {
    match target {
        Target::InsertVolume { insert }
        | Target::InsertPan { insert }
        | Target::EffectMix { insert, .. }
        | Target::EffectParam { insert, .. }
        | Target::SendLevel { insert, .. }
        | Target::EffectEnabled { insert, .. }
        | Target::EffectPluginParam { insert, .. } => Some(insert),
        Target::ChannelVolume { .. }
        | Target::ChannelPluginParam { .. }
        | Target::ChannelPan { .. }
        | Target::ChannelParam { .. }
        | Target::ChannelPitch { .. }
        | Target::ChannelSetting { .. }
        | Target::Tempo => None,
    }
}

/// Whether the parameter at this address still belongs to the same channel, track or effect.
pub(crate) fn same_target(before: &Project, after: &Project, target: &mut Target) -> bool {
    if after.automation_scale(target).is_none() {
        return false;
    }
    let same_track = |i: usize| before.mixer.get(i).map(|t| t.instance) == after.mixer.get(i).map(|t| t.instance);
    if target_insert(target).is_some_and(|i| !same_track(*i)) {
        return false;
    }
    if let Some((insert, slot)) = target_effect(target) {
        let instance = |p: &Project| p.mixer.get(*insert)?.effects.get(*slot).map(|fx| fx.instance);
        return instance(before) == instance(after);
    }
    match *target {
        Target::SendLevel { to, .. } => same_track(to),
        Target::ChannelParam { channel, .. } => {
            let kind = |p: &Project| p.channels.iter().find(|c| c.id == channel).map(|c| c.plugin.kind);
            kind(before) == kind(after)
        }
        _ => true,
    }
}

/// Rebuilds the mixer as `order` lists it (each entry the present index of the insert that goes
/// there, `None` for a blank one) and renumbers everything that names an insert: channel routes,
/// playlist tracks' links, sends and sidechains, automation targets, controller links and the
/// selection. What named an insert that is gone goes with it, except channels, which fall back to
/// the master.
fn renumber(s: &mut Session, order: &[Option<usize>]) {
    let to = |old: usize| order.iter().position(|o| *o == Some(old));
    let project = s.edit();
    let old = std::mem::take(&mut project.mixer);
    project.mixer = order.iter().map(|o| o.and_then(|i| old.get(i).cloned()).unwrap_or_default()).collect();
    for ch in &mut project.channels {
        ch.insert = to(ch.insert).unwrap_or(0);
    }
    // A playlist track linked to a mixer track that goes is unlinked.
    for track in project.tracks.iter_mut().chain(project.arrangements.iter_mut().flat_map(|a| &mut a.tracks)) {
        track.insert = track.insert.and_then(to);
    }
    retarget(s, |target| {
        let moved = |i: &mut usize| to(*i).map(|new| *i = new).is_some();
        // A send is named by both of its ends.
        let sent = if let Target::SendLevel { to, .. } = target { moved(to) } else { true };
        sent && target_insert(target).is_none_or(moved)
    });
    // Sends to a track that is gone go, once what drives the sends names the tracks by their new places.
    for at in 0..order.len() {
        keep_sends(s, at, |send| to(send.to).map(|new| send.to = new).is_some());
    }
    s.insert = to(s.insert).unwrap_or(s.insert);
}

/// Passes everything that names an automation target through `keep`, which renumbers the target
/// in place or says that what it named is gone: then the controller link goes, a Peak Controller's
/// link and a control surface control's link, the automation clip with its playlist clips, and what
/// the session remembered of it.
pub(crate) fn retarget(s: &mut Session, mut keep: impl FnMut(&mut Target) -> bool) {
    let project = s.edit();
    project.controllers.retain_mut(|link| keep(&mut link.target));
    for slot in project.mixer.iter_mut().flat_map(|insert| &mut insert.effects) {
        slot.link = slot.link.take().and_then(|mut target| keep(&mut target).then_some(target));
    }
    // A control of the control surface stays, linked to nothing.
    for control in &mut project.surface {
        control.target = control.target.take().and_then(|mut target| keep(&mut target).then_some(target));
    }
    // Automation clips are addressed by index too: the playlist follows the ones that stay.
    let mut kept = 0;
    let mut place = |a: &mut loopcraft_project::AutomationClip| {
        let place = keep(&mut a.target).then_some(kept);
        kept += usize::from(place.is_some());
        place
    };
    let places: Vec<Option<usize>> = project.automation.iter_mut().map(&mut place).collect();
    let mut stays = places.iter();
    project.automation.retain(|_| stays.next().is_some_and(Option::is_some));
    let mut follows = |clip: &mut loopcraft_project::Clip| match &mut clip.source {
        ClipSource::Automation { index } => places.get(*index).is_none_or(|place| place.map(|new| *index = new).is_some()),
        ClipSource::Pattern { .. } | ClipSource::Audio { .. } => true,
    };
    for clips in project.clip_lists() {
        clips.retain_mut(&mut follows);
    }
    s.controllers.retain_waiting(&mut keep);
    s.controllers.last_tweaked = s.controllers.last_tweaked.take().and_then(|mut tweak| keep(&mut tweak.target).then_some(tweak));
    // A Peak Controller that waited for a parameter is named by its place, which may be another's now.
    s.controllers.linking = None;
}

/// Sets, clears or waits for what the controller (Peak or Envelope) in a slot drives.
fn link_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let at = slot_at(s, p)?;
    let slot = s.project.mixer.get(at.0).ok_or_else(|| missing("mixer track", at.0))?.effects.get(at.1).ok_or_else(|| missing("effect slot", at.1))?;
    let kind = slot.plugin.kind;
    if kind.controller().is_none() {
        return Err(Error::BadParam(format!("the effect in slot {} is no Peak or Envelope Controller: only those drive a parameter", at.1)));
    }
    let clear = flag(p, "clear")?.unwrap_or(false);
    if let Some(wait) = flag(p, "learn")? {
        s.controllers.linking = wait.then_some(at);
        return Ok(json!({"waiting": wait}));
    }
    s.controllers.linking = None;
    if clear {
        slot_mut(s, p)?.link = None;
        return Ok(json!({"linked": false}));
    }
    let target = if p.get("target").is_some_and(|target| !target.is_null()) { parse_target(p)? } else { crate::controllers::last_tweaked(s)? };
    let label = describe(s, &target)?.0;
    if !s.project.can_link(&target) {
        return Err(Error::BadParam(format!("a {} can't drive {}: the length of the song goes by it", kind.label(), label.to_lowercase())));
    }
    slot_mut(s, p)?.link = Some(target);
    Ok(json!({"linked": true, "label": label}))
}

fn move_insert(s: &mut Session, p: &Value) -> Result<Value> {
    let from = track(s, p)?;
    let to = (need(p, "to")? as usize).clamp(1, s.project.mixer.len().saturating_sub(1));
    let mut order: Vec<Option<usize>> = (0..s.project.mixer.len()).map(Some).collect();
    order.remove(from);
    order.insert(to, Some(from));
    renumber(s, &order);
    Ok(json!({"insert": to}))
}

fn add_insert(s: &mut Session, p: &Value) -> Result<Value> {
    let len = s.project.mixer.len();
    let after = index(p, "after", len.saturating_sub(1))?;
    if after >= len {
        return Err(missing("mixer track", after));
    }
    if len >= MAX_INSERTS {
        return Err(Error::BadParam(format!("a project holds at most {MAX_INSERTS} mixer tracks")));
    }
    let mut order: Vec<Option<usize>> = (0..len).map(Some).collect();
    order.insert(after + 1, None);
    renumber(s, &order);
    s.insert = after + 1;
    Ok(json!({"insert": after + 1}))
}

fn remove_insert(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track(s, p)?;
    let order: Vec<Option<usize>> = (0..s.project.mixer.len()).filter(|n| *n != i).map(Some).collect();
    renumber(s, &order);
    Ok(json!({"inserts": order.len()}))
}

/// The mixer tracks fed by something other than a channel or a send: the Playlist tracks of every
/// arrangement, the metronome and the live input while it is monitored.
pub(crate) fn fed_from_outside(s: &Session) -> Vec<usize> {
    let (project, prefs) = (&s.project, s.prefs());
    let tracks = project.tracks.iter().chain(project.arrangements.iter().flat_map(|a| &a.tracks)).filter_map(|track| track.insert);
    let metronome = usize::try_from(prefs.metronome_track).ok();
    let monitor = s.monitor_input.then_some(prefs.monitor_track as usize);
    tracks.chain(metronome).chain(monitor).collect()
}

/// Deletes, as one step, every mixer track nothing plays into or names: no channel, Playlist track,
/// metronome, automation clip or controller link, and no send (sidechain too) from a track that
/// stays. A track with effects stays unless `with_effects`; the master always stays.
fn trim_unused(s: &mut Session, p: &Value) -> Result<Value> {
    let with_effects = flag(p, "with_effects")?.unwrap_or(false);
    let project = &s.project;
    let mut kept: Vec<bool> = project.mixer.iter().enumerate().map(|(i, ins)| i == 0 || (!with_effects && !ins.effects.is_empty())).collect();
    let slots = project.mixer.iter().flat_map(|ins| &ins.effects).filter_map(|slot| slot.link.as_ref());
    let surface = project.surface.iter().filter_map(|control| control.target.as_ref());
    let targets = project.automation.iter().map(|a| &a.target).chain(project.controllers.iter().map(|link| &link.target)).chain(slots).chain(surface);
    let named = targets.filter_map(|t| target_insert(&mut t.clone()).copied());
    for i in project.channels.iter().map(|ch| ch.insert).chain(fed_from_outside(s)).chain(named) {
        if let Some(k) = kept.get_mut(i) {
            *k = true;
        }
    }
    // What a track that stays sends into stays too, however indirectly.
    let stays = |kept: &[bool]| kept.iter().enumerate().filter(|(_, k)| **k).map(|(i, _)| i).collect::<Vec<_>>();
    let mut queue = stays(&kept);
    while let Some(i) = queue.pop() {
        for send in project.mixer.get(i).map_or(&[][..], |ins| &ins.sends) {
            if let Some(k) = kept.get_mut(send.to).filter(|k| !**k) {
                *k = true;
                queue.push(send.to);
            }
        }
    }
    let order: Vec<Option<usize>> = stays(&kept).into_iter().map(Some).collect();
    let removed = kept.len() - order.len();
    if removed > 0 {
        renumber(s, &order);
    }
    Ok(json!({"removed": removed, "inserts": order.len()}))
}

/// Gives `dst` the sound of `src`: its name, colour, level, pan and effects. `dst` keeps its own
/// routing, mute and solo. `src` may come from a file: its numbers are brought into range. What a
/// Peak or Envelope Controller in it drove comes along, as the place in the mixer or the channel
/// it named; only a controller has a link ([`unlink_unknown`] drops what a project lacks). An
/// installed plugin is loaded anew, in the state `src` has.
fn adopt(dst: &mut Insert, src: Insert) {
    let within = |v: f32, min: f32, max: f32, or: f32| if v.is_finite() { v.clamp(min, max) } else { or };
    dst.name = src.name.chars().take(64).collect();
    dst.color = src.color;
    dst.volume = within(src.volume, 0.0, 2.0, 1.0);
    dst.pan = within(src.pan, -1.0, 1.0, 0.0);
    dst.invert = src.invert;
    dst.swap = src.swap;
    dst.width = within(src.width, 0.0, 2.0, 1.0);
    dst.effects = src
        .effects
        .into_iter()
        // An instrument is no effect: an opened project drops it from a mixer track too.
        .filter(|fx| !fx.plugin.kind.is_generator())
        .take(MAX_EFFECTS)
        .map(|fx| {
            let link = fx.link.clone().filter(|_| fx.plugin.kind.controller().is_some());
            let mut fx = EffectSlot { mix: within(fx.mix, 0.0, 1.0, 1.0), link, ..fx };
            fx.plugin.params.truncate(fx.plugin.kind.params().len());
            fx.plugin.params = (0..fx.plugin.params.len()).map(|i| fx.plugin.get(i)).collect();
            fx.renew();
            if let Some(hosted) = &mut fx.plugin.hosted {
                hosted.uid = 0;
            }
            fx
        })
        .collect();
}

/// Mixer track `i`, cloned with the settings its installed plugins have now, and a warning for
/// each that could not give them: `kept` (the copy, the file) has the ones it was last saved with.
fn copied(s: &Session, i: usize, kept: &str) -> Result<(Insert, Vec<String>)> {
    let mut insert = s.project.mixer.get(i).ok_or_else(|| missing("mixer track", i))?.clone();
    let unkept = insert.effects.iter_mut().filter_map(|fx| crate::hosting::copied(s, &mut fx.plugin, kept)).collect();
    Ok((insert, unkept))
}

fn duplicate(s: &mut Session, p: &Value) -> Result<Value> {
    let from = index(p, "insert", s.insert)?;
    need(p, "to")?;
    let to = index(p, "to", 0)?;
    let (src, unkept) = copied(s, from, "copy")?;
    if to == from {
        return Err(Error::BadParam(format!("mixer track {from} is the one being copied")));
    }
    adopt(s.edit().mixer.get_mut(to).ok_or_else(|| missing("mixer track", to))?, src);
    reslot(s, to, |_| None);
    Ok(crate::with_warnings(json!({"to": to}), unkept))
}

fn save_state(s: &mut Session, p: &Value) -> Result<Value> {
    let mut path = path_of(p)?.to_string();
    if std::path::Path::new(&path).extension().is_none() {
        path = format!("{path}.{MIXER_STATE_EXTENSION}");
    }
    let i = index(p, "insert", s.insert)?;
    let mut state = Insert::default();
    let (src, unkept) = copied(s, i, "file")?;
    adopt(&mut state, src);
    let json = serde_json::to_vec_pretty(&state).map_err(|e| Error::Io(e.to_string()))?;
    // Atomic: a failed save never truncates the file that was there.
    craft_atomic::atomic_write(std::path::Path::new(&path), &json).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    Ok(crate::with_warnings(json!({"path": path}), unkept))
}

fn load_state(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let not_a_state = |why: String| Error::Io(format!("{path} is not a mixer track state: {why}"));
    let bytes = crate::read_file(path).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    let json: Value = serde_json::from_slice(&bytes).map_err(|e| not_a_state(e.to_string()))?;
    // Every field has a default, so any JSON object would load: a state is known by its effects.
    if !json.get("effects").is_some_and(Value::is_array) {
        return Err(not_a_state("it lists no effects".into()));
    }
    let state: Insert = serde_json::from_value(json).map_err(|e| not_a_state(e.to_string()))?;
    let instruments = state.effects.iter().filter(|fx| fx.plugin.kind.is_generator()).count();
    let effects = (state.effects.len() - instruments).min(MAX_EFFECTS);
    let at = index(p, "insert", s.insert)?;
    // What named the effects the track had goes with them; the links of the effects it gets name
    // places in the mixer as they are once it has them.
    reslot(s, at, |_| None);
    adopt(insert_mut(s, p)?, state);
    let mut warnings = unlink_unknown(s, at);
    if instruments > 0 {
        warnings.push(format!("{instruments} instrument(s) in the file's effect slots were left out: a mixer track holds only effects"));
    }
    // The files its effects play (a reverb's impulse response) are read, or reported.
    let given: Vec<_> = s.project.mixer.get(at).map_or(Vec::new(), |insert| insert.effects.iter().map(|slot| slot.plugin.clone()).collect());
    warnings.extend(s.load_impulses(&given));
    Ok(json!({"effects": effects, "warnings": warnings}))
}

/// Removes the link of each controller on insert `at` whose target this project cannot drive (a
/// state saved from another project may name a channel or mixer track it lacks), with a warning
/// for each.
fn unlink_unknown(s: &mut Session, at: usize) -> Vec<String> {
    let Some(insert) = s.project.mixer.get(at) else { return Vec::new() };
    let lost: Vec<usize> =
        insert.effects.iter().enumerate().filter(|(_, fx)| fx.link.as_ref().is_some_and(|t| !s.project.can_link(t))).map(|(n, _)| n).collect();
    let mut warnings = Vec::new();
    for n in lost {
        let Some(fx) = s.edit().mixer.get_mut(at).and_then(|insert| insert.effects.get_mut(n)) else { continue };
        let Some(target) = fx.link.take() else { continue };
        let named = serde_json::to_string(&target).unwrap_or_default();
        warnings.push(format!("the {} in slot {n} drove {named}, which this project does not have: it is loaded unlinked", fx.plugin.kind.label()));
    }
    warnings
}

fn layout(s: &mut Session, p: &Value) -> Result<Value> {
    s.view.mixer_layout = match p.get("layout") {
        None | Some(Value::Null) => match s.view.mixer_layout {
            MixerLayout::Compact => MixerLayout::Wide,
            MixerLayout::Wide => MixerLayout::Large,
            MixerLayout::Large => MixerLayout::Compact,
        },
        Some(name) => serde_json::from_value(name.clone()).map_err(|_| Error::BadParam(format!("layout {name} is not compact, wide or large")))?,
    };
    Ok(json!({"layout": s.view.mixer_layout}))
}

/// Back to a blank strip: unity gain, centred, unmuted, no effects, routed to the master.
fn reset_track(s: &mut Session, p: &Value) -> Result<Value> {
    let at = index(p, "insert", s.insert)?;
    keep_sends(s, at, |_| false);
    let insert = insert_mut(s, p)?;
    // Still the same track: what is bound to it (the click) stays on it.
    *insert = Insert { instance: insert.instance, ..Default::default() };
    reslot(s, at, |_| None);
    Ok(Value::Null)
}

#[cfg(test)]
mod tests {
    #[test]
    fn effects_reorder_and_tracks_reset() {
        let mut s = crate::Session::default();
        for kind in ["reverb", "delay", "filter"] {
            s.execute("mixer.addEffect", &serde_json::json!({"insert": 2, "kind": kind})).unwrap();
        }
        assert_eq!(s.execute("mixer.moveEffect", &serde_json::json!({"insert": 2, "slot": 0, "to": 99})).unwrap()["slot"], 2);
        let kinds: Vec<_> = s.project.mixer[2].effects.iter().map(|e| e.plugin.kind.id()).collect();
        assert_eq!(kinds, ["delay", "filter", "reverb"]);
        assert!(s.execute("mixer.moveEffect", &serde_json::json!({"insert": 2, "slot": 7, "to": 0})).is_err());
        s.execute("mixer.set", &serde_json::json!({"insert": 2, "volume": 0.3, "name": "Bus"})).unwrap();
        s.execute("mixer.reset", &serde_json::json!({"insert": 2})).unwrap();
        assert_eq!(s.project.mixer[2], Default::default());
    }

    use super::*;

    fn send(s: &mut Session, insert: usize, to: usize, level: f64) -> Result<Value> {
        s.execute("mixer.send", &json!({"insert": insert, "to": to, "level": level}))
    }

    #[test]
    fn sends_are_set_replaced_and_removed() {
        let mut s = Session::default();
        send(&mut s, 1, 2, 0.5).unwrap();
        send(&mut s, 1, 2, 7.0).unwrap();
        assert_eq!(s.project.mixer[1].sends, [Send { to: 2, level: 1.0, sidechain: false }]);
        send(&mut s, 1, 2, 0.0).unwrap();
        assert!(s.project.mixer[1].sends.is_empty());
        // The selected insert is the default source; undo takes the send back.
        s.insert = 3;
        s.execute("mixer.send", &json!({"to": 4, "level": 1})).unwrap();
        assert_eq!(s.project.mixer[3].sends.len(), 1);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project.mixer[3].sends.is_empty());
    }

    #[test]
    fn the_master_route_is_a_flag_and_send_to_zero_sets_it() {
        let mut s = Session::default();
        assert!(s.project.mixer[1].to_master);
        s.execute("mixer.route", &json!({"insert": 1, "to_master": false})).unwrap();
        assert!(!s.project.mixer[1].to_master);
        send(&mut s, 1, 0, 0.3).unwrap();
        assert!(s.project.mixer[1].to_master && s.project.mixer[1].sends.is_empty());
        send(&mut s, 1, 0, 0.0).unwrap();
        assert!(!s.project.mixer[1].to_master);
    }

    #[test]
    fn loops_and_bad_targets_are_refused_and_change_nothing() {
        let mut s = Session::default();
        send(&mut s, 1, 2, 1.0).unwrap();
        send(&mut s, 2, 3, 1.0).unwrap();
        let before = s.project.clone();
        assert_eq!(send(&mut s, 3, 1, 1.0), Err(Error::BadParam("sending mixer track 3 to 1 would make a feedback loop: 3 > 1 > 2 > 3".into())));
        assert!(matches!(send(&mut s, 2, 1, 0.5), Err(Error::BadParam(m)) if m.ends_with("2 > 1 > 2")));
        assert!(matches!(send(&mut s, 1, 1, 1.0), Err(Error::BadParam(_))));
        assert!(matches!(send(&mut s, 0, 1, 1.0), Err(Error::BadParam(_))));
        assert!(matches!(send(&mut s, 1, 999, 1.0), Err(Error::NotFound(_))));
        assert!(matches!(send(&mut s, 999, 1, 1.0), Err(Error::NotFound(_))));
        assert!(s.execute("mixer.send", &json!({"insert": 1, "to": 2})).is_err());
        assert!(s.execute("mixer.route", &json!({"insert": 0, "to_master": false})).is_err());
        assert!(s.execute("mixer.route", &json!({"insert": 1})).is_err());
        assert_eq!(s.project, before);
        // Removing a send never needs the loop check, and a diamond is not a loop.
        send(&mut s, 1, 3, 1.0).unwrap();
        send(&mut s, 2, 3, 0.0).unwrap();
    }

    #[test]
    fn sidechain_makes_toggles_and_keeps_the_send() {
        let mut s = Session::default();
        let sidechain = |s: &mut Session, p: Value| s.execute("mixer.sidechain", &p);
        assert_eq!(sidechain(&mut s, json!({"insert": 1, "to": 2})).unwrap(), json!({"level": 1.0, "sidechain": true}));
        assert_eq!(s.inspect()["project"]["mixer"][1]["sends"], json!([{"to": 2, "level": 1.0, "sidechain": true}]));
        // The level command leaves the flag alone; the flag leaves the level alone.
        send(&mut s, 1, 2, 0.5).unwrap();
        assert_eq!(s.project.mixer[1].sends, [Send { to: 2, level: 0.5, sidechain: true }]);
        sidechain(&mut s, json!({"from": 1, "to": 2})).unwrap();
        // `insert` wins when both are given.
        sidechain(&mut s, json!({"insert": 1, "from": 3, "to": 2, "on": false})).unwrap();
        assert_eq!(s.project.mixer[1].sends, [Send { to: 2, level: 0.5, sidechain: false }]);
        // The selected insert is the default source; a sidechain is a dependency like any send.
        s.insert = 3;
        sidechain(&mut s, json!({"to": 1, "on": true})).unwrap();
        assert!(s.project.mixer[3].sends[0].sidechain);
        let before = s.project.clone();
        assert!(matches!(sidechain(&mut s, json!({"from": 2, "to": 3})), Err(Error::BadParam(m)) if m.ends_with("2 > 3 > 1 > 2")));
        for bad in [
            json!({"from": 1, "to": 0}),
            json!({"from": 0, "to": 1}),
            json!({"from": 1, "to": 1}),
            json!({"from": 1, "to": 999}),
            json!({"from": 1}),
            json!({"insert": 0, "from": 1, "to": 2}),
        ] {
            assert!(sidechain(&mut s, bad).is_err());
        }
        assert_eq!(s.project, before);
    }

    #[test]
    fn route_to_leaves_one_destination() {
        let mut s = Session::default();
        send(&mut s, 1, 2, 0.5).unwrap();
        s.execute("mixer.sidechain", &json!({"from": 1, "to": 3})).unwrap();
        s.execute("mixer.routeTo", &json!({"insert": 1, "to": 3})).unwrap();
        assert_eq!(s.project.mixer[1].sends, [Send { to: 3, level: 1.0, sidechain: false }]);
        assert!(!s.project.mixer[1].to_master);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project.mixer[1].sends.len(), 2, "one undo step");
        s.execute("mixer.routeTo", &json!({"insert": 1, "to": 0})).unwrap();
        assert!(s.project.mixer[1].to_master && s.project.mixer[1].sends.is_empty());
        assert!(s.execute("mixer.routeTo", &json!({"insert": 1, "to": 1})).is_err());
        assert!(s.execute("mixer.routeTo", &json!({"insert": 1})).is_err());
    }

    #[test]
    fn moved_added_and_deleted_tracks_take_what_names_them_along() {
        use loopcraft_project::{ClipSource, ControllerLink, Target};
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        // Insert 2 (the clap's) sends to 5 and keys 3; 4 sends to 2. It has automation and a controller.
        send(&mut s, 2, 5, 0.5).unwrap();
        run(&mut s, "mixer.sidechain", json!({"insert": 2, "to": 3}));
        send(&mut s, 4, 2, 1.0).unwrap();
        run(&mut s, "mixer.set", json!({"insert": 2, "name": "Clap"}));
        run(&mut s, "automation.add", json!({"target": {"type": "insert-pan", "insert": 4}, "place": true}));
        run(&mut s, "automation.add", json!({"target": {"type": "insert-volume", "insert": 2}, "place": true}));
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "place": true}));
        s.edit().controllers = vec![
            ControllerLink { channel: 0, cc: 7, target: Target::InsertVolume { insert: 2 }, mapping: Default::default() },
            ControllerLink { channel: 0, cc: 8, target: Target::ChannelPan { channel: 1 }, mapping: Default::default() },
        ];
        s.insert = 2;

        assert_eq!(run(&mut s, "mixer.moveInsert", json!({"to": 4})), json!({"insert": 4}));
        let p = &s.project;
        assert_eq!((p.mixer[4].name.as_str(), s.insert), ("Clap", 4));
        assert_eq!(p.channels.iter().map(|c| c.insert).collect::<Vec<_>>(), [1, 4, 2, 3], "the clap's channel follows; the two behind close up");
        assert_eq!(p.mixer[4].sends, [Send { to: 5, level: 0.5, sidechain: false }, Send { to: 2, level: 1.0, sidechain: true }]);
        assert_eq!(p.mixer[3].sends, [Send { to: 4, level: 1.0, sidechain: false }]);
        assert_eq!(p.automation[0].target, Target::InsertPan { insert: 3 });
        assert_eq!(p.automation[1].target, Target::InsertVolume { insert: 4 });
        assert_eq!(p.controllers[0].target, Target::InsertVolume { insert: 4 });
        // One undo step puts all of it back; the far end is the last track, and the master stays.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.mixer[2].name.as_str(), s.project.channels[1].insert), ("Clap", 2));
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(run(&mut s, "mixer.moveInsert", json!({"insert": 1, "to": 999}))["insert"], s.project.mixer.len() - 1);
        let last = s.project.mixer.len() - 1;
        run(&mut s, "mixer.moveInsert", json!({"insert": last, "to": 0}));
        assert_eq!(s.project.channels[0].insert, 1, "to 0 is the first place after the master");
        for bad in [json!({"insert": 0, "to": 3}), json!({"insert": 999, "to": 3}), json!({"insert": 2})] {
            assert!(s.execute("mixer.moveInsert", &bad).is_err(), "{bad}");
        }

        // A new track pushes the later ones along and is selected.
        let len = s.project.mixer.len();
        assert_eq!(run(&mut s, "mixer.addInsert", json!({"after": 1})), json!({"insert": 2}));
        let p = &s.project;
        assert_eq!((p.mixer.len(), &p.mixer[2], s.insert, p.mixer[5].name.as_str()), (len + 1, &Insert::default(), 2, "Clap"));
        assert_eq!((p.channels[1].insert, &p.controllers[0].target, p.mixer[4].sends[0].to), (5, &Target::InsertVolume { insert: 5 }, 5));
        assert_eq!(run(&mut s, "mixer.addInsert", json!({}))["insert"], len + 1, "at the end by default");
        assert!(s.execute("mixer.addInsert", &json!({"after": 999})).is_err());

        // Deleting the clap's track: its channel plays on the master, the send into it, its
        // automation clip (with the playlist clip) and its controller link go; the rest closes up.
        s.insert = 5;
        run(&mut s, "mixer.removeInsert", json!({}));
        let p = &s.project;
        assert_eq!((p.mixer.len(), p.channels[1].insert, s.insert), (len + 1, 0, 5));
        assert!(p.mixer.iter().all(|ins| ins.name != "Clap") && p.mixer[4].sends.is_empty());
        assert_eq!(p.automation.iter().map(|a| &a.target).collect::<Vec<_>>(), [&Target::InsertPan { insert: 4 }, &Target::Tempo]);
        let placed: Vec<_> = p.clips.iter().map(|c| &c.source).collect();
        assert_eq!(placed, [&ClipSource::Automation { index: 0 }, &ClipSource::Automation { index: 1 }]);
        assert_eq!(p.controllers, [ControllerLink { channel: 0, cc: 8, target: Target::ChannelPan { channel: 1 }, mapping: Default::default() }]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.automation.len(), s.project.clips.len(), s.project.controllers.len()), (3, 3, 2));
        assert!(s.execute("mixer.removeInsert", &json!({"insert": 0})).is_err() && s.execute("mixer.removeInsert", &json!({"insert": 999})).is_err());

        // There is a most, and a mixer can be emptied down to its master.
        while s.project.mixer.len() < MAX_INSERTS {
            run(&mut s, "mixer.addInsert", json!({}));
        }
        assert!(matches!(s.execute("mixer.addInsert", &json!({})), Err(Error::BadParam(m)) if m.contains("at most")));
        while s.project.mixer.len() > 1 {
            run(&mut s, "mixer.removeInsert", json!({"insert": 1}));
        }
        assert!(s.project.channels.iter().all(|c| c.insert == 0) && s.insert == 0);
        assert!(s.execute("mixer.removeInsert", &json!({})).is_err() && s.execute("mixer.moveInsert", &json!({"to": 1})).is_err());
    }

    /// A mixer of the master and 20 tracks; the channels play into 1 and 2, nothing else names a track.
    fn twenty_tracks() -> Session {
        let mut s = Session::default();
        let project = s.edit();
        project.mixer = (0..21).map(|i| Insert { name: format!("T{i}"), ..Default::default() }).collect();
        for (n, ch) in project.channels.iter_mut().enumerate() {
            ch.insert = if n == 0 { 1 } else { 2 };
        }
        for track in project.tracks.iter_mut().chain(project.arrangements.iter_mut().flat_map(|a| &mut a.tracks)) {
            track.insert = None;
        }
        project.automation.clear();
        project.controllers.clear();
        s
    }

    fn names(s: &Session) -> Vec<&str> {
        s.project.mixer.iter().map(|ins| ins.name.as_str()).collect()
    }

    #[test]
    fn trimming_keeps_what_plays_into_a_track_and_one_undo_brings_the_rest_back() {
        let mut s = twenty_tracks();
        send(&mut s, 2, 7, 1.0).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 5, "kind": "eq"})).unwrap();
        // An empty track that sends on keeps nothing alive: it is not used itself.
        send(&mut s, 9, 10, 1.0).unwrap();
        let before = s.project.clone();
        let channels = |s: &Session| s.project.channels.iter().map(|ch| s.project.mixer[ch.insert].name.clone()).collect::<Vec<_>>();
        let played = channels(&s);

        assert_eq!(s.execute("mixer.trimUnused", &json!({})).unwrap(), json!({"removed": 16, "inserts": 5}));
        assert_eq!(names(&s), ["T0", "T1", "T2", "T5", "T7"]);
        assert_eq!(channels(&s), played, "the channels play into the same strips");
        assert_eq!(s.project.mixer[2].sends, [Send { to: 4, level: 1.0, sidechain: false }]);
        assert_eq!(s.execute("mixer.trimUnused", &json!({})).unwrap()["removed"], 0, "nothing more to trim");

        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before, "one undo step brings all 20 tracks back with their routing");
        assert_eq!(s.execute("mixer.trimUnused", &json!({"with_effects": true})).unwrap(), json!({"removed": 17, "inserts": 4}));
        assert_eq!(names(&s), ["T0", "T1", "T2", "T7"]);
        assert!(s.execute("mixer.trimUnused", &json!({"with_effects": "yes"})).is_err());
    }

    #[test]
    fn trimming_follows_the_live_input_through_its_strip_and_undo() {
        let mut s = twenty_tracks();
        s.edit().mixer[7].volume = 0.5;
        s.execute("options.set", &json!({"monitor_track": 7})).unwrap();
        s.execute("options.monitorInput", &json!({"on": true})).unwrap();
        let check = |s: &Session, track: usize| {
            assert_eq!(s.prefs().monitor_track as usize, track);
            assert_eq!(s.project.mixer[track].name, "T7");
            s.with_renderer(|r| {
                let ring = r.monitor_ring();
                for _ in 0..4096 {
                    ring.push(0.25, 0.25);
                }
                let mut out = [0.0; 2048];
                r.render(&mut out);
                assert!(out.iter().all(|sample| (*sample - 0.125).abs() < 1e-6));
            });
        };
        check(&s, 7);
        s.execute("mixer.trimUnused", &json!({"with_effects": true})).unwrap();
        check(&s, 3);
        assert_eq!(s.execute("mixer.trimUnused", &json!({})).unwrap()["removed"], 0);
        s.execute("edit.undo", &json!({})).unwrap();
        check(&s, 7);
        s.execute("options.monitorInput", &json!({"on": false})).unwrap();
        s.execute("mixer.trimUnused", &json!({})).unwrap();
        assert!(!names(&s).contains(&"T7"));
        s.execute("options.set", &json!({"monitor_track": 0})).unwrap();
    }

    #[test]
    fn trimming_keeps_tracks_that_playlist_tracks_the_metronome_automation_and_controllers_name() {
        use loopcraft_project::{ControllerLink, Target};
        let mut s = twenty_tracks();
        s.edit().tracks[0].insert = Some(3);
        s.execute("options.set", &json!({"metronome_track": 4})).unwrap();
        s.execute("automation.add", &json!({"target": {"type": "insert-pan", "insert": 6}, "place": true})).unwrap();
        s.edit().controllers = vec![ControllerLink { channel: 0, cc: 7, target: Target::InsertVolume { insert: 8 }, mapping: Default::default() }];
        // A Peak Controller on a used track drives track 11; track 1 keys 12's sidechain, 12 feeds 13.
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "peak-controller"})).unwrap();
        s.execute("mixer.linkEffect", &json!({"insert": 1, "slot": 0, "target": {"type": "insert-volume", "insert": 11}})).unwrap();
        s.execute("mixer.sidechain", &json!({"insert": 1, "to": 12})).unwrap();
        send(&mut s, 12, 13, 1.0).unwrap();

        assert_eq!(s.execute("mixer.trimUnused", &json!({"with_effects": true})).unwrap()["inserts"], 10);
        assert_eq!(names(&s), ["T0", "T1", "T2", "T3", "T4", "T6", "T8", "T11", "T12", "T13"]);
        let p = &s.project;
        assert_eq!((p.tracks[0].insert, s.prefs().metronome_track), (Some(3), 4));
        assert_eq!((&p.automation[0].target, &p.controllers[0].target), (&Target::InsertPan { insert: 5 }, &Target::InsertVolume { insert: 6 }));
        assert_eq!(p.mixer[1].effects[0].link, Some(Target::InsertVolume { insert: 7 }));
        s.execute("options.set", &json!({"metronome_track": 0})).unwrap();
    }

    #[test]
    fn reversed_polarity_cancels_aligned_clips_after_reopening() {
        use loopcraft_audio::{PlayMode, render_offline};
        use loopcraft_audiofile::{WavFormat, encode_wav};
        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-polarity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sample = dir.join("tone.wav");
        let tone = loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![(0..8000).map(|i| 0.05 * (i as f32 * 0.07).sin()).collect()] };
        std::fs::write(&sample, encode_wav(&tone, WavFormat::Float32)).unwrap();

        let mut s = Session::default();
        for (track, insert) in [(0, 1), (1, 2)] {
            let added = s.execute("file.importSample", &json!({"path": sample})).unwrap();
            let channel = &added["channel"];
            s.execute("channel.set", &json!({"channel": channel, "insert": insert})).unwrap();
            s.execute("playlist.addClip", &json!({"track": track, "audio": channel, "start": 0})).unwrap();
        }
        let render = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Song, 0.0);
        let summed = render(&s);
        assert!(summed.channels.iter().all(|ch| ch.iter().any(|x| x.abs() > 0.02)));
        s.execute("mixer.set", &json!({"insert": 2, "invert": true})).unwrap();
        let assert_cancelled = |s: &Session| {
            let master = render(s);
            assert_eq!(master.frames(), summed.frames());
            assert_eq!(master.channels.len(), 2);
            assert!(master.channels.iter().flatten().all(|x| x.abs() < 1e-6));
        };
        assert_cancelled(&s);

        let path = dir.join("mix.loopproj");
        s.execute("file.save", &json!({"path": path})).unwrap();
        let mut reopened = Session::default();
        assert_eq!(reopened.execute("file.open", &json!({"path": path})).unwrap()["warnings"], json!([]));
        assert_cancelled(&reopened);
        reopened.execute("mixer.set", &json!({"insert": 2, "invert": false})).unwrap();
        assert_eq!(render(&reopened).channels, summed.channels);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn stereo_width_narrows_to_mono_and_widens_only_the_side_after_reopening() {
        use loopcraft_audio::{PlayMode, render_offline};
        use loopcraft_audiofile::{WavFormat, encode_wav};
        use loopcraft_dsp::pan_gains;
        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-width-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Each pulse starts after silence, clear of the de-click at the start of the sample.
        let pulse: Vec<f32> = (0..8000).map(|i| if (8..48).contains(&(i % 400)) { 0.1 } else { 0.0 }).collect();
        // A session playing a stereo file through insert 1.
        let session = |name: &str, right: Vec<f32>| {
            let sample = dir.join(name);
            let wav = loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![pulse.clone(), right] };
            std::fs::write(&sample, encode_wav(&wav, WavFormat::Float32)).unwrap();
            let mut s = Session::default();
            let added = s.execute("file.importSample", &json!({"path": sample})).unwrap();
            s.execute("channel.set", &json!({"channel": &added["channel"], "insert": 1})).unwrap();
            s.execute("playlist.addClip", &json!({"track": 0, "audio": &added["channel"], "start": 0})).unwrap();
            (s, added["channel"].as_u64().unwrap() as usize)
        };
        let render = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Song, 0.0).channels;
        let side = |out: &[Vec<f32>]| out[0].iter().zip(&out[1]).map(|(l, r)| (l - r).abs()).fold(0.0, f32::max);
        let peak = |ch: &[f32]| ch.iter().fold(0.0f32, |m, x| m.max(x.abs()));

        let (mut s, sampler) = session("left.wav", vec![0.0; 8000]);
        s.execute("channel.set", &json!({"channel": sampler, "volume": 0.7})).unwrap();
        s.execute("mixer.set", &json!({"insert": 1, "volume": 0.8})).unwrap();
        let neutral = render(&s);
        // Neutral width reproduces the input at the channel's, the track's and the master's pan and level.
        let (ch, ins, master) = (&s.project.channels[sampler], &s.project.mixer[1], &s.project.mixer[0]);
        let left = ch.volume * ins.volume * master.volume * pan_gains(ch.pan).0 * pan_gains(ins.pan).0 * pan_gains(master.pan).0;
        assert!(left > 0.05 && left < 0.7, "{left}");
        let expected = [pulse.iter().map(|x| x * left).collect::<Vec<f32>>(), vec![0.0; pulse.len()]];
        assert_eq!(neutral.len(), 2);
        for (out, want) in neutral.iter().zip(&expected) {
            assert!(out.len() >= want.len() && out[want.len()..].iter().all(|x| x.abs() < 1e-6));
            assert!(out.iter().zip(want).all(|(x, y)| (x - y).abs() < 1e-6), "the pulse passes through unchanged");
        }
        s.execute("mixer.set", &json!({"insert": 1, "width": 0.0})).unwrap();
        let assert_mono = |s: &Session| {
            let mono = render(s);
            assert!(side(&mono) < 1e-6 && peak(&mono[1]) > 0.02, "both sides carry the pulse alike");
        };
        assert_mono(&s);
        let path = dir.join("width.loopproj");
        s.execute("file.save", &json!({"path": path})).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", &json!({"path": path})).unwrap();
        assert_eq!(reopened.project.mixer[1].width, 0.0);
        assert_mono(&reopened);
        reopened.execute("mixer.set", &json!({"insert": 1, "width": 1.0})).unwrap();
        assert_eq!(render(&reopened), neutral);
        reopened.execute("mixer.set", &json!({"insert": 1, "width": 9.0})).unwrap();
        assert_eq!(reopened.project.mixer[1].width, 2.0, "held to twice the width");
        assert!(side(&render(&reopened)) > side(&neutral), "widening increases the difference between the channels");

        let (mut same, _) = session("both.wav", pulse.clone());
        let centred = render(&same);
        same.execute("mixer.set", &json!({"insert": 1, "width": 2.0})).unwrap();
        let widened = render(&same);
        assert!(side(&widened) < 1e-6 && peak(&widened[0]) > 0.05);
        assert_eq!(widened, centred);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn swapping_a_tracks_sides_moves_its_signal_across_before_the_pan_and_after_reopening() {
        use loopcraft_audio::{PlayMode, render_offline};
        use loopcraft_audiofile::{WavFormat, encode_wav};
        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let pulse: Vec<f32> = (0..8000).map(|i| if (8..48).contains(&(i % 400)) { 0.1 } else { 0.0 }).collect();
        // A session playing a stereo file with sound on one side only through insert 1.
        let session = |name: &str, channels: Vec<Vec<f32>>| {
            let sample = dir.join(name);
            std::fs::write(&sample, encode_wav(&loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels }, WavFormat::Float32)).unwrap();
            let mut s = Session::default();
            let added = s.execute("file.importSample", &json!({"path": sample})).unwrap();
            s.execute("channel.set", &json!({"channel": &added["channel"], "insert": 1})).unwrap();
            s.execute("playlist.addClip", &json!({"track": 0, "audio": &added["channel"], "start": 0})).unwrap();
            s
        };
        let render = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Song, 0.0).channels;
        let peak = |ch: &[f32]| ch.iter().fold(0.0f32, |m, x| m.max(x.abs()));
        let sides = |s: &Session| {
            let out = render(s);
            (peak(&out[0]), peak(&out[1]))
        };

        let mut s = session("left.wav", vec![pulse.clone(), vec![0.0; 8000]]);
        let (l, r) = sides(&s);
        assert!(l > 0.02 && r < 1e-6, "left only as it comes: {l} {r}");
        let neutral = render(&s);
        s.execute("mixer.set", &json!({"insert": 1, "swap": true})).unwrap();
        let assert_swapped = |s: &Session| {
            let (sl, sr) = sides(s);
            assert!(sl < 1e-6 && (sr - l).abs() < 1e-6, "right only, as loud: {sl} {sr}");
        };
        assert_swapped(&s);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(!s.project.mixer[1].swap);
        assert_eq!(render(&s), neutral, "undo puts it back on the left");
        s.execute("edit.redo", &json!({})).unwrap();
        assert_swapped(&s);

        let path = dir.join("swap.loopproj");
        s.execute("file.save", &json!({"path": path})).unwrap();
        let mut reopened = Session::default();
        reopened.execute("file.open", &json!({"path": path})).unwrap();
        assert!(reopened.project.mixer[1].swap);
        assert_swapped(&reopened);
        reopened.execute("mixer.set", &json!({"insert": 1, "swap": false})).unwrap();
        assert_eq!(render(&reopened), neutral, "turned off, back on the left");

        // Pan acts on what the swap gives it: the right input panned hard left stays on the left.
        let mut right = session("right.wav", vec![vec![0.0; 8000], pulse.clone()]);
        right.execute("mixer.set", &json!({"insert": 1, "swap": true, "pan": -1.0})).unwrap();
        let (pl, pr) = sides(&right);
        assert!(pl > 0.02 && pr < 1e-6, "{pl} {pr}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_track_state_is_copied_saved_and_loaded_without_its_routing() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        run(
            &mut s,
            "mixer.set",
            json!({"insert": 1, "name": "Drums", "volume": 0.5, "pan": -0.25, "color": "#102030", "muted": true, "invert": true, "swap": true, "width": 0.5}),
        );
        assert!(s.project.mixer[1].invert && s.project.mixer[1].swap && s.project.mixer[1].width == 0.5);
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "delay"}));
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "mix": 0.4, "param": "feedback", "value": 0.7}));
        send(&mut s, 1, 4, 1.0).unwrap();
        send(&mut s, 2, 3, 0.5).unwrap();
        run(&mut s, "mixer.route", json!({"insert": 2, "to_master": false}));

        run(&mut s, "mixer.duplicate", json!({"insert": 1, "to": 2}));
        let (from, to) = (&s.project.mixer[1], &s.project.mixer[2]);
        assert_eq!(
            (&to.name, to.color, to.volume, to.pan, to.invert, to.swap, to.width, &to.effects),
            (&from.name, from.color, from.volume, from.pan, true, true, 0.5, &from.effects)
        );
        assert_eq!((to.muted, to.to_master, &to.sends), (false, false, &vec![Send { to: 3, level: 0.5, sidechain: false }]), "routing and mute are its own");
        for bad in [json!({"insert": 1, "to": 1}), json!({"insert": 1, "to": 999}), json!({"insert": 999, "to": 1}), json!({"insert": 1})] {
            assert!(s.execute("mixer.duplicate", &bad).is_err(), "{bad}");
        }

        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-state-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let revision = s.revision;
        let saved = run(&mut s, "mixer.saveState", json!({"insert": 1, "path": dir.join("drums").to_str().unwrap()}));
        let path = saved["path"].as_str().unwrap().to_string();
        assert!(path.ends_with("drums.loopmix") && s.revision == revision, "saving changes nothing in the project");
        s.insert = 6;
        assert_eq!(run(&mut s, "mixer.loadState", json!({"path": path})), json!({"effects": 1, "warnings": []}));
        let (from, to) = (&s.project.mixer[1], &s.project.mixer[6]);
        assert_eq!(
            (&to.name, to.volume, to.invert, to.swap, &to.effects, to.muted, &to.sends),
            (&from.name, from.volume, true, true, &from.effects, false, &Vec::new())
        );
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.mixer[6], Insert::default());

        // What a file says is brought into range; a file that is no state changes nothing.
        let wild = dir.join("wild.loopmix");
        let slots: Vec<_> = (0..40).map(|_| json!({"mix": 9.0})).collect();
        std::fs::write(&wild, json!({"volume": 1e9, "pan": -7, "name": "x".repeat(500), "effects": slots, "sends": [{"to": 6, "level": 1}]}).to_string())
            .unwrap();
        run(&mut s, "mixer.loadState", json!({"path": wild.to_str().unwrap()}));
        let ins = &s.project.mixer[6];
        assert_eq!((ins.volume, ins.pan, ins.name.len(), ins.effects.len(), ins.effects[0].mix, ins.sends.len()), (2.0, -1.0, 64, MAX_EFFECTS, 1.0, 0));
        // An instrument is no effect, as a project that is opened has it; a parameter is held to its range.
        let odd = dir.join("odd.loopmix");
        std::fs::write(&odd, r#"{"effects": [{"plugin": {"kind": "triple-osc"}}, {"plugin": {"kind": "reverb", "params": [50, -3, 9, 9]}}]}"#).unwrap();
        let loaded = run(&mut s, "mixer.loadState", json!({"path": odd.to_str().unwrap()}));
        let kept: Vec<_> = s.project.mixer[6].effects.iter().map(|fx| fx.plugin.clone()).collect();
        assert!(kept.len() == 1 && kept[0].kind == PluginKind::Reverb, "{kept:?}");
        let ranges = PluginKind::Reverb.params().iter().map(|d| d.min..=d.max);
        assert!(kept[0].params.len() == 4 && kept[0].params.iter().zip(ranges).all(|(v, range)| range.contains(v)), "{kept:?}");
        assert_eq!((loaded["effects"].as_u64(), loaded["warnings"].as_array().map(Vec::len)), (Some(1), Some(1)), "{loaded}");
        let before = s.project.clone();
        for (name, text) in [("project.loopmix", r#"{"tempo": 120, "mixer": []}"#), ("list.loopmix", "[1, 2]"), ("torn.loopmix", r#"{"effects": [{"plu"#)] {
            std::fs::write(dir.join(name), text).unwrap();
            let loaded = s.execute("mixer.loadState", &json!({"path": dir.join(name).to_str().unwrap()}));
            assert!(matches!(&loaded, Err(Error::Io(m)) if m.contains("is not a mixer track state")), "{name}: {loaded:?}");
        }
        assert!(s.execute("mixer.loadState", &json!({"path": dir.join("none.loopmix").to_str().unwrap()})).is_err());
        assert!(s.execute("mixer.loadState", &json!({})).is_err() && s.execute("mixer.saveState", &json!({"insert": 999, "path": path})).is_err());
        assert_eq!(s.project, before);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_track_state_brings_its_impulse_response_into_a_fresh_session() {
        use loopcraft_audiofile::{WavFormat, encode_wav};
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-impulse-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut echo = vec![0.0f32; 1600];
        echo[800] = 0.5;
        let wav = encode_wav(&loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![echo] }, WavFormat::Float32);
        let file = dir.join("echo.wav");
        std::fs::write(&file, &wav).unwrap();
        let mut s = Session::default();
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "convolution"}));
        run(&mut s, "mixer.effect", json!({"insert": 1, "slot": 0, "sample": file.to_str().unwrap()}));
        let state = dir.join("verb.loopmix");
        run(&mut s, "mixer.saveState", json!({"insert": 1, "path": state.to_str().unwrap()}));

        // A fresh session reads the file the state's reverb plays.
        let mut fresh = Session::default();
        assert_eq!(run(&mut fresh, "mixer.loadState", json!({"insert": 2, "path": state.to_str().unwrap()}))["warnings"], json!([]));
        assert_eq!(fresh.sample(file.to_str().unwrap()).map(|a| a.sample_rate), Some(8000));
        // A file that is gone is reported, and the reverb plays its synthesised space.
        std::fs::remove_file(&file).unwrap();
        let mut gone = Session::default();
        let warnings = run(&mut gone, "mixer.loadState", json!({"insert": 2, "path": state.to_str().unwrap()}))["warnings"].clone();
        assert!(warnings.as_array().is_some_and(|w| w.len() == 1 && w[0].as_str().is_some_and(|w| w.contains("echo.wav"))), "{warnings}");
        // A file that claims a rate no response is read at is reported as well.
        let mut wild = wav.clone();
        // (The rate is 12 bytes into the format chunk.)
        let rate = wild.windows(4).position(|w| w == b"fmt ").unwrap() + 12;
        wild[rate..rate + 4].copy_from_slice(&4_000_000_000u32.to_le_bytes());
        std::fs::write(&file, &wild).unwrap();
        let mut odd = Session::default();
        let warnings = run(&mut odd, "mixer.loadState", json!({"insert": 2, "path": state.to_str().unwrap()}))["warnings"].clone();
        assert!(warnings.as_array().is_some_and(|w| w.len() == 1 && w[0].as_str().is_some_and(|w| w.contains("sample rate"))), "{warnings}");
        // So is one that was in the bank already (a sampler's, say), once.
        let mut cached = Session::default();
        cached.add_sample(file.to_str().unwrap(), loopcraft_dsp::AudioBuffer { sample_rate: 1, channels: vec![vec![0.5; 10]] });
        let warnings = run(&mut cached, "mixer.loadState", json!({"insert": 2, "path": state.to_str().unwrap()}))["warnings"].clone();
        assert!(warnings.as_array().is_some_and(|w| w.len() == 1 && w[0].as_str().is_some_and(|w| w.contains("sample rate"))), "{warnings}");
        cached.add_sample("silent.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 10]] });
        let warnings = run(&mut cached, "mixer.effect", json!({"insert": 2, "slot": 0, "sample": "silent.wav"}))["warnings"].clone();
        assert!(warnings.as_array().is_some_and(|w| w.len() == 1 && w[0].as_str().is_some_and(|w| w.contains("silence"))), "{warnings}");
        // And a project opened with such a response in the bank says so too.
        let mut opened = Session::default();
        opened.add_sample("silent.wav", loopcraft_dsp::AudioBuffer { sample_rate: 8000, channels: vec![vec![0.0; 10]] });
        let warnings = opened.replace_project((*cached.project).clone(), None);
        assert!(warnings.iter().filter(|w| w.starts_with("silent.wav: ") && w.contains("silence")).count() == 1, "{warnings:?}");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_copied_controller_follows_its_effect_through_slot_and_track_moves_and_undo() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        for kind in ["peak-controller", "delay", "reverb"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        run(&mut s, "mixer.linkEffect", json!({"insert": 2, "slot": 0, "target": {"type": "effect-mix", "insert": 2, "slot": 1}}));
        run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 0}));
        run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 2, "to": 1}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2}));
        assert_eq!(s.project.mixer[2].effects[3].link, Some(Target::EffectMix { insert: 2, slot: 2 }));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "mixer.moveInsert", json!({"insert": 2, "to": 4}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2}));
        assert_eq!(s.project.mixer[2].effects[0].link, Some(Target::EffectMix { insert: 4, slot: 1 }));
    }

    #[test]
    fn a_pasted_controller_does_not_drive_what_took_its_targets_place() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        for kind in ["envelope-controller", "delay", "delay"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        run(&mut s, "mixer.linkEffect", json!({"insert": 2, "slot": 0, "target": {"type": "effect-enabled", "insert": 2, "slot": 1}}));
        run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 0}));
        // A second Delay in the same slot has a perfectly valid switch of its own.
        for (id, p) in [("mixer.removeEffect", json!({"insert": 2, "slot": 1})), ("mixer.replaceEffect", json!({"insert": 2, "slot": 1, "kind": "delay"}))] {
            run(&mut s, id, p);
            run(&mut s, "mixer.pasteEffect", json!({"insert": 3}));
            assert_eq!(s.project.mixer[3].effects[0].link, None, "{id}");
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
        }
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2, "slot": 1}));
        assert_eq!(s.project.mixer[2].effects[1].link, None, "the paste itself replaced the target");
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 3}));
        assert_eq!(s.project.mixer[3].effects[0].link, Some(Target::EffectEnabled { insert: 2, slot: 1 }));

        // A link to the track itself needs no effect instance.
        run(&mut s, "mixer.linkEffect", json!({"insert": 2, "slot": 0, "target": {"type": "insert-volume", "insert": 2}}));
        run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 0}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2, "slot": 1}));
        assert_eq!(s.project.mixer[2].effects[1].link, Some(Target::InsertVolume { insert: 2 }));
    }

    #[test]
    fn a_copy_and_its_original_moved_or_pasted_over_each_other_are_told_apart() {
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let instances = |s: &Session| s.project.mixer[2].effects.iter().map(|slot| slot.instance).collect::<Vec<_>>();
        // A controller and its copy beside it: set the same, but two effects for the renderer.
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "envelope-controller"}));
        run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 0}));
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2}));
        let [original, copy] = instances(&s)[..] else { panic!("two controllers") };
        assert_ne!(original, copy);
        // Moving one past the other is a change, and undone like one.
        let revision = s.revision;
        run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 1, "to": 0}));
        assert_eq!(instances(&s), [copy, original], "the move is kept");
        assert_eq!(s.revision, revision + 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(instances(&s), [original, copy]);
        // A paste over its like is a new effect there.
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2, "slot": 1}));
        let pasted = instances(&s);
        assert!(pasted[0] == original && pasted[1] != copy && pasted[1] != original, "{pasted:?}");
    }

    #[test]
    fn effects_are_replaced_copied_and_pasted_and_automation_follows_a_moved_one() {
        use loopcraft_project::Target;
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let kinds = |s: &Session, insert: usize| s.project.mixer[insert].effects.iter().map(|e| e.plugin.kind.id()).collect::<Vec<_>>();
        for kind in ["reverb", "delay", "filter"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 1, "mix": 0.3, "enabled": false, "param": "feedback", "value": 0.7}));
        run(&mut s, "automation.add", json!({"target": {"type": "effect-mix", "insert": 2, "slot": 1}}));
        run(&mut s, "automation.add", json!({"target": {"type": "effect-param", "insert": 2, "slot": 2, "param": 0}}));
        // Another track's slot of the same number stays where it is.
        s.edit().automation.push(loopcraft_project::AutomationClip { target: Target::EffectMix { insert: 3, slot: 1 }, ..Default::default() });
        run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 1, "to": 0}));
        let targets: Vec<_> = s.project.automation.iter().map(|a| a.target.clone()).collect();
        let moved = [Target::EffectMix { insert: 2, slot: 0 }, Target::EffectParam { insert: 2, slot: 2, param: 0 }, Target::EffectMix { insert: 3, slot: 1 }];
        assert_eq!(targets, moved);

        // Replacing keeps the slot's mix and switch; the plugin starts from its defaults.
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "chorus"}));
        let slot = &s.project.mixer[2].effects[0];
        assert_eq!((slot.plugin.clone(), slot.mix, slot.enabled), (Plugin::new(loopcraft_project::PluginKind::Chorus), 0.3, false));
        for bad in [json!({"insert": 2, "slot": 0, "kind": "pluck"}), json!({"insert": 2, "slot": 9, "kind": "delay"}), json!({"insert": 2, "slot": 0})] {
            assert!(s.execute("mixer.replaceEffect", &bad).is_err(), "{bad}");
        }

        // Nothing copied yet; then a copy is pasted over a slot, and into a new one elsewhere.
        assert!(s.execute("mixer.pasteEffect", &json!({"insert": 3})).is_err());
        let revision = s.revision;
        assert_eq!(run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 0})), json!({"kind": "chorus"}));
        assert_eq!(s.revision, revision, "copying changes nothing");
        assert_eq!(run(&mut s, "mixer.pasteEffect", json!({"insert": 2, "slot": 2})), json!({"slot": 2}));
        assert_eq!(run(&mut s, "mixer.pasteEffect", json!({"insert": 3})), json!({"slot": 0}));
        assert_eq!((kinds(&s, 2), kinds(&s, 3)), (vec!["chorus", "reverb", "chorus"], vec!["chorus"]));
        assert_eq!(s.project.mixer[3].effects[0], s.project.mixer[2].effects[0]);
        // Each paste is an effect of its own for the renderer, as is a replacement and a copied track.
        let instance = |s: &Session, insert: usize, slot: usize| s.project.mixer[insert].effects[slot].instance;
        let pasted = [instance(&s, 2, 0), instance(&s, 2, 2), instance(&s, 3, 0)];
        assert!(pasted[0] != pasted[1] && pasted[1] != pasted[2] && pasted[0] != pasted[2], "{pasted:?}");
        let replaced = instance(&s, 2, 1);
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 1, "kind": "delay"}));
        assert_ne!(instance(&s, 2, 1), replaced);
        run(&mut s, "mixer.duplicate", json!({"insert": 2, "to": 4}));
        assert!((0..3).all(|slot| instance(&s, 4, slot) != instance(&s, 2, slot)));
        // And an edit around an effect leaves it the one it was.
        let kept = instance(&s, 2, 2);
        run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 2, "to": 0}));
        assert_eq!(instance(&s, 2, 0), kept);
        assert!(
            s.execute("mixer.pasteEffect", &json!({"insert": 3, "slot": 5})).is_err()
                && s.execute("mixer.copyEffect", &json!({"insert": 3, "slot": 5})).is_err()
        );
        for _ in 1..MAX_EFFECTS {
            run(&mut s, "mixer.pasteEffect", json!({"insert": 3}));
        }
        assert!(s.execute("mixer.pasteEffect", &json!({"insert": 3})).is_err(), "the track is full");
    }

    #[test]
    fn a_track_holds_25_effects_that_save_reopen_and_all_play() {
        use loopcraft_audio::{PlayMode, render_offline};
        assert_eq!(MAX_EFFECTS, 25);
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let at = s.project.channels[0].insert;
        run(&mut s, "channel.step", json!({"channel": 0, "step": 0}));
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 0}));
        let peak = |s: &Session| render_offline(s.project.clone(), s.bank(), 8000, PlayMode::Song, 0.2).peak();
        let dry = peak(&s);
        // Ten, an eleventh past the old limit, then pasted copies up to the last slot.
        for kind in ["reverb", "delay", "filter", "chorus", "eq", "compressor", "distortion", "phaser", "flanger", "tremolo", "bitcrusher"] {
            run(&mut s, "mixer.addEffect", json!({"insert": at, "kind": kind}));
        }
        for slot in 0..11 {
            run(&mut s, "mixer.effect", json!({"insert": at, "slot": slot, "enabled": false}));
        }
        run(&mut s, "mixer.copyEffect", json!({"insert": at, "slot": 10}));
        for _ in 11..MAX_EFFECTS - 1 {
            run(&mut s, "mixer.pasteEffect", json!({"insert": at}));
        }
        run(&mut s, "mixer.addEffect", json!({"insert": at, "kind": "widener"}));
        let last = MAX_EFFECTS - 1;
        run(&mut s, "mixer.effect", json!({"insert": at, "slot": last, "param": "gain", "value": -24.0, "mix": 0.9}));
        // The last effect plays: it takes the track down by its gain.
        let wet = peak(&s);
        assert!(wet > 0.0 && wet < dry * 0.25, "{wet} of {dry}");
        // A 26th is refused, by any way in, and the chain stays as it was.
        let full = s.project.mixer[at].effects.clone();
        assert_eq!((full.len(), full[last].plugin.kind.id(), full[last].mix), (MAX_EFFECTS, "widener", 0.9));
        for (id, p) in [("mixer.addEffect", json!({"insert": at, "kind": "reverb"})), ("mixer.pasteEffect", json!({"insert": at}))] {
            assert!(s.execute(id, &p).is_err(), "{id}");
            assert_eq!(s.project.mixer[at].effects, full);
        }

        // The project and a saved track state both bring all 25 back, in order and as they were set.
        let dir = std::env::temp_dir().join(format!("loopcraft-full-rack-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let project = run(&mut s, "file.save", json!({"path": dir.join("full").to_str().unwrap()}))["path"].clone();
        let state = run(&mut s, "mixer.saveState", json!({"insert": at, "path": dir.join("full").to_str().unwrap()}))["path"].clone();
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": project}));
        assert_eq!(opened.project.mixer[at].effects, full);
        assert!(peak(&opened) < dry * 0.25);
        opened.insert = 5;
        assert_eq!(run(&mut opened, "mixer.loadState", json!({"path": state}))["effects"], json!(MAX_EFFECTS));
        let kinds = |effects: &[EffectSlot]| effects.iter().map(|fx| (fx.plugin.clone(), fx.mix, fx.enabled)).collect::<Vec<_>>();
        assert_eq!(kinds(&opened.project.mixer[5].effects), kinds(&full));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_curve_on_an_installed_plugins_parameter_follows_its_plugin_and_goes_with_it() {
        use loopcraft_project::Hosted;
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        let installed =
            |name: &str, uid: u64, instrument: bool| Plugin::of_hosted(Hosted { id: name.into(), name: name.into(), uid, ..Hosted::default() }, instrument);
        let project = s.edit();
        project.mixer[2].effects =
            [("Verb", 9101), ("Echo", 9102)].map(|(name, uid)| EffectSlot { plugin: installed(name, uid, false), ..EffectSlot::default() }).to_vec();
        project.channels[1].plugin = installed("Synth", 9103, true);
        let synth = project.channels[1].id;
        run(&mut s, "automation.add", json!({"target": {"type": "effect-plugin-param", "insert": 2, "slot": 1, "id": 9}, "place": true}));
        run(&mut s, "automation.add", json!({"target": {"type": "channel-plugin-param", "channel": synth, "id": 4}, "place": true}));
        let automated = |s: &Session| s.project.automation.iter().map(|a| (a.name.clone(), a.target.clone())).collect::<Vec<_>>();
        let echo = |slot: usize| ("Echo parameter 9".to_string(), Target::EffectPluginParam { insert: 2, slot, id: 9 });
        let synth_curve = ("Synth parameter 4".to_string(), Target::ChannelPluginParam { channel: synth, id: 4 });
        assert_eq!(automated(&s), [echo(1), synth_curve.clone()], "named by the plugin, and by the id while its copy is not loaded");
        // A built-in effect or instrument has no parameters by id.
        let built_in = json!({"target": {"type": "effect-plugin-param", "insert": 1, "slot": 0, "id": 9}});
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "reverb"}));
        assert!(s.execute("automation.add", &built_in).is_err());
        assert!(s.execute("automation.add", &json!({"target": {"type": "channel-plugin-param", "channel": s.project.channels[0].id, "id": 4}})).is_err());

        // The plugin before it goes: the curve follows its plugin to its new slot.
        run(&mut s, "mixer.removeEffect", json!({"insert": 2, "slot": 0}));
        assert_eq!(automated(&s), [echo(0), synth_curve.clone()]);
        // Another plugin in its slot has parameters of its own: the curve goes, and its clip.
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "reverb"}));
        assert_eq!(automated(&s), [synth_curve]);
        assert_eq!(s.project.clips.iter().filter(|c| matches!(c.source, ClipSource::Automation { .. })).count(), 1);
        run(&mut s, "channel.remove", json!({"channel": 1}));
        assert!(automated(&s).is_empty());
    }

    #[test]
    fn a_curve_on_an_installed_plugins_parameter_is_checked_against_the_sessions_own_copy() {
        use loopcraft_audio::hosted::{self, Loader, Note, Param, Transport};
        use loopcraft_project::Hosted;
        /// `knobs` lists Cutoff (3) and a Meter automation cannot drive (8); `silent` lists none.
        /// Their default, 1 of 0..4, is half way along their own 0..1 (its units are its square, four times over).
        struct Stand(bool);
        impl hosted::Plugin for Stand {
            fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
            fn params(&self) -> Vec<Param> {
                let param =
                    |id, name: &str, automatable| Param { id, name: name.into(), min: 0.0, max: 4.0, default: 1.0, normal_default: 0.5, steps: 0, automatable };
                if self.0 { vec![param(3, "Cutoff", true), param(8, "Meter", false)] } else { Vec::new() }
            }
        }
        struct Loads;
        impl Loader for Loads {
            fn load(&self, entry: &Hosted, _: &[u8], _: f32, _: usize) -> std::result::Result<Box<dyn hosted::Plugin>, String> {
                // Only these: every other plugin of the engine's tests still fails to load.
                match entry.id.as_str() {
                    "knobs" => Ok(Box::new(Stand(true))),
                    "silent" => Ok(Box::new(Stand(false))),
                    other => Err(format!("no plugin {other}")),
                }
            }
        }
        hosted::set_loader(Box::new(Loads));
        // Two sessions, each with its own plugin under the same uid.
        let session = |id: &str| {
            let mut s = Session::default();
            s.edit().channels[1].plugin = Plugin::of_hosted(Hosted { id: id.into(), name: id.into(), uid: 9301, ..Hosted::default() }, true);
            s.execute("channel.select", &json!({"channel": 0})).unwrap();
            for _ in 0..500 {
                if s.with_renderer(|r| r.hosts().get(9301).is_some()) {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            s
        };
        let (mut knobs, mut silent) = (session("knobs"), session("silent"));
        let add = |s: &mut Session, id: u32| {
            let channel = s.project.channels[1].id;
            s.execute("automation.add", &json!({"target": {"type": "channel-plugin-param", "channel": channel, "id": id}}))
        };
        add(&mut knobs, 3).unwrap();
        let curve = knobs.project.automation.last().unwrap();
        assert_eq!((curve.name.as_str(), curve.points[0].value), ("knobs Cutoff", 0.5), "named by its copy, at its default as the plugin's 0..1 puts it");
        assert!(add(&mut knobs, 8).is_err(), "not one automation can drive");
        assert!(add(&mut knobs, 5).is_err(), "not one it lists");
        // A loaded copy that lists no parameters has none to drive, whatever the other session's says.
        assert!(add(&mut silent, 3).is_err() && silent.project.automation.is_empty());

        // A MIDI controller or a control-surface control cannot drive one: refused, not linked to nothing.
        let target = json!({"type": "channel-plugin-param", "channel": knobs.project.channels[1].id, "id": 3});
        assert!(knobs.execute("controller.link", &json!({"target": target, "cc": 74})).is_err() && knobs.project.controllers.is_empty());
        assert!(knobs.execute("surface.add", &json!({"target": target})).is_err() && knobs.project.surface.is_empty());
    }

    #[test]
    fn what_names_an_effect_or_a_channel_follows_it_or_goes_with_it() {
        use loopcraft_project::{ClipSource, ControllerLink, Target};
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        for kind in ["reverb", "chorus", "filter"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        let mix = |slot: usize| Target::EffectMix { insert: 2, slot };
        let param = |slot: usize, param: usize| Target::EffectParam { insert: 2, slot, param };
        // The reverb's mix, the chorus's mix parameter (its third) and a parameter of the clap, each on the playlist.
        for target in [json!({"type": "effect-mix", "insert": 2, "slot": 0}), json!({"type": "effect-param", "insert": 2, "slot": 1, "param": 2})] {
            run(&mut s, "automation.add", json!({"target": target, "place": true}));
        }
        run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": 2, "param": 0}, "place": true}));
        let links = [param(0, 0), param(1, 0), mix(2), Target::EffectMix { insert: 3, slot: 1 }, Target::ChannelVolume { channel: 2 }];
        s.edit().controllers = links.into_iter().zip(1..).map(|(target, cc)| ControllerLink { channel: 0, cc, target, mapping: Default::default() }).collect();
        let automated = |s: &Session| s.project.automation.iter().map(|a| a.target.clone()).collect::<Vec<_>>();
        let linked = |s: &Session| s.project.controllers.iter().map(|link| (link.cc, link.target.clone())).collect::<Vec<_>>();
        let placed = |s: &Session| s.project.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>();
        let clap = Target::ChannelParam { channel: 2, param: 0 };

        // The reverb goes: what named it goes with it (and its clip), what named the two after it moves up.
        run(&mut s, "mixer.removeEffect", json!({"insert": 2, "slot": 0}));
        assert_eq!(automated(&s), [param(0, 2), clap.clone()]);
        assert_eq!(placed(&s), [ClipSource::Automation { index: 0 }, ClipSource::Automation { index: 1 }]);
        let elsewhere = (4, Target::EffectMix { insert: 3, slot: 1 });
        assert_eq!(linked(&s), [(2, param(0, 0)), (3, mix(1)), elsewhere.clone(), (5, Target::ChannelVolume { channel: 2 })]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((automated(&s).len(), placed(&s).len(), linked(&s).len()), (3, 3, 5), "one undo step");
        run(&mut s, "edit.redo", json!({}));

        // A flanger for the chorus: its mix is the fourth parameter, its rate still the first.
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "flanger"}));
        assert_eq!((automated(&s)[0].clone(), linked(&s)[0].clone()), (param(0, 3), (2, param(0, 0))));
        // A reverb has neither: what drove them goes, and the link to the next slot's mix stays.
        run(&mut s, "mixer.copyEffect", json!({"insert": 2, "slot": 1}));
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "reverb"}));
        assert_eq!((automated(&s), placed(&s)), (vec![clap], vec![ClipSource::Automation { index: 0 }]));
        assert_eq!(linked(&s).len(), 3);
        // Pasting over a slot is replacing its plugin; resetting the track leaves none to name.
        s.edit().controllers.push(ControllerLink { channel: 0, cc: 9, target: param(0, 3), mapping: Default::default() });
        run(&mut s, "mixer.pasteEffect", json!({"insert": 2, "slot": 0}));
        assert_eq!(linked(&s).len(), 3, "a filter has no dry level");
        run(&mut s, "mixer.reset", json!({"insert": 2}));
        assert_eq!(linked(&s), [elsewhere.clone(), (5, Target::ChannelVolume { channel: 2 })]);

        // The clap goes: its automation clip, that clip's place on the playlist and its controller link go too.
        run(&mut s, "channel.remove", json!({"channel": 1}));
        assert!(automated(&s).is_empty() && placed(&s).is_empty());
        assert_eq!(linked(&s), [elsewhere]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((automated(&s).len(), placed(&s).len(), linked(&s).len()), (1, 1, 2), "one undo step");
    }

    #[test]
    fn what_drives_a_send_stays_with_it_through_whatever_is_done_to_the_sends_and_tracks_around_it() {
        use loopcraft_project::{ControllerLink, Target};
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        // Track 2 sends to 5, 3 and 7, each at a level of its own and each with a clip named after
        // where it goes; a controller moves the one to 3, and track 4 has a send to 5 as well.
        let levels = [(5, 0.5), (3, 0.25), (7, 0.75)];
        for (to, level) in levels {
            send(&mut s, 2, to, level).unwrap();
            run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 2, "to": to}, "name": format!("to {to}"), "place": true}));
        }
        send(&mut s, 4, 5, 0.125).unwrap();
        run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 4, "to": 5}, "name": "other", "place": true}));
        run(&mut s, "controller.link", json!({"target": {"type": "send-level", "insert": 2, "to": 3}, "cc": 7}));
        for (n, name) in ["a", "b", "c", "d", "e", "f", "g"].into_iter().enumerate() {
            run(&mut s, "mixer.set", json!({"insert": n + 1, "name": name}));
        }
        // Every clip, by its name, with the level of the send it drives now: its own, whatever the tracks are called by now.
        let driven = |s: &Session| {
            let level = |target: &Target| s.project.automation_units(target).map(|level| (level * 1000.0) as u32);
            let named = |target: &Target| match target {
                Target::SendLevel { insert, to } => format!("{}>{}", s.project.mixer[*insert].name, s.project.mixer[*to].name),
                other => format!("{other:?}"),
            };
            let clips: Vec<_> = s.project.automation.iter().map(|clip| (clip.name.clone(), named(&clip.target), level(&clip.target))).collect();
            assert_eq!(s.project.clips.len(), clips.len(), "a clip on the playlist for each");
            (clips, s.project.controllers.iter().map(|link| named(&link.target)).collect::<Vec<_>>())
        };
        let clip = |name: &str, send: &str, level: u32| (name.to_string(), send.to_string(), Some(level));
        let all = vec![clip("to 5", "b>e", 500), clip("to 3", "b>c", 250), clip("to 7", "b>g", 750), clip("other", "d>e", 125)];
        assert_eq!(driven(&s), (all.clone(), vec!["b>c".to_string()]));

        // The first send goes: its clip goes with it, and the two after it still drive their own
        // (by place, the clip of the send to 3 would now move the one to 7).
        send(&mut s, 2, 5, 0.0).unwrap();
        let rest = vec![all[1].clone(), all[2].clone(), all[3].clone()];
        assert_eq!(driven(&s), (rest.clone(), vec!["b>c".to_string()]));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(driven(&s).0, all, "one undo step");
        // The sends in another order (a file, or another program, may list them any way).
        s.edit().mixer[2].sends.reverse();
        assert_eq!(driven(&s).0, all);
        // Tracks move, come and go around them: before, between and behind the two ends.
        for (id, p) in [
            ("mixer.moveInsert", json!({"insert": 1, "to": 6})),
            ("mixer.addInsert", json!({"after": 0})),
            ("mixer.moveInsert", json!({"insert": 4, "to": 1})),
            ("mixer.removeInsert", json!({"insert": 2})),
            ("mixer.moveInsert", json!({"insert": 2, "to": 20})),
        ] {
            run(&mut s, id, p.clone());
            assert_eq!(driven(&s), (all.clone(), vec!["b>c".to_string()]), "{id} {p}");
        }
        // The track a send goes to is deleted: that send, its clip and its controller go, no other.
        let at = |s: &Session, name: &str| s.project.mixer.iter().position(|insert| insert.name == name).unwrap();
        let c = at(&s, "c");
        run(&mut s, "mixer.removeInsert", json!({"insert": c}));
        assert_eq!(driven(&s), (vec![all[0].clone(), all[2].clone(), all[3].clone()], Vec::new()));
        // Routing the track to one of its sends alone leaves that one's clip; deleting the track itself, none of its own.
        let (b, g) = (at(&s, "b"), at(&s, "g"));
        run(&mut s, "mixer.routeTo", json!({"insert": b, "to": g}));
        assert_eq!(driven(&s).0, [clip("to 7", "b>g", 1000), all[3].clone()]);
        run(&mut s, "mixer.removeInsert", json!({"insert": b}));
        assert_eq!(driven(&s).0, [all[3].clone()]);
        // A controller link learned from tweaking a send names it the same way.
        let (d, e) = (at(&s, "d"), at(&s, "e"));
        s.edit().controllers.push(ControllerLink { channel: 0, cc: 9, target: Target::SendLevel { insert: d, to: e }, mapping: Default::default() });
        run(&mut s, "mixer.moveInsert", json!({"insert": e, "to": 1}));
        assert_eq!(driven(&s), (vec![all[3].clone()], vec!["d>e".to_string()]));
    }

    #[test]
    fn a_peak_controller_keeps_its_link_wherever_it_and_its_target_move_and_loses_it_with_the_target() {
        use loopcraft_project::Target;
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        for kind in ["reverb", "peak-controller", "delay"] {
            run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": kind}));
        }
        run(&mut s, "mixer.addEffect", json!({"insert": 4, "kind": "filter"}));
        run(&mut s, "mixer.addEffect", json!({"insert": 4, "kind": "chorus"}));
        // The link of the one Peak Controller there is, wherever it is.
        let link = |s: &Session| {
            let mut slots = s.project.mixer.iter().enumerate().flat_map(|(i, insert)| insert.effects.iter().enumerate().map(move |(n, fx)| (i, n, fx)));
            let found = slots.find(|(_, _, fx)| fx.plugin.kind == loopcraft_project::PluginKind::PeakController);
            found.map(|(i, n, fx)| ((i, n), fx.link.clone()))
        };
        let chorus = |insert: usize, slot: usize| Some(Target::EffectParam { insert, slot, param: 1 });
        let linked = run(&mut s, "mixer.linkEffect", json!({"insert": 2, "slot": 1, "target": {"type": "effect-param", "insert": 4, "slot": 1, "param": 1}}));
        assert_eq!((linked["label"].as_str(), link(&s)), (Some("Chorus Depth"), Some(((2, 1), chorus(4, 1)))));
        // Only a Peak Controller is linked, to something the project has, and never to the tempo.
        for bad in [
            json!({"insert": 2, "slot": 0, "target": {"type": "insert-volume", "insert": 3}}),
            json!({"insert": 2, "slot": 9, "target": {"type": "insert-volume", "insert": 3}}),
            json!({"insert": 2, "slot": 1, "target": {"type": "insert-volume", "insert": 99}}),
            json!({"insert": 2, "slot": 1, "target": {"type": "tempo"}}),
            json!({"insert": 2, "slot": 1, "target": "nonsense"}),
        ] {
            assert!(s.execute("mixer.linkEffect", &bad).is_err() && link(&s) == Some(((2, 1), chorus(4, 1))), "{bad}");
        }

        // The controller moves in its chain, its track moves, the target's effect and track move: the link follows.
        run(&mut s, "mixer.moveEffect", json!({"insert": 2, "slot": 1, "to": 0}));
        assert_eq!(link(&s), Some(((2, 0), chorus(4, 1))));
        run(&mut s, "mixer.moveInsert", json!({"insert": 2, "to": 7}));
        assert_eq!(link(&s), Some(((7, 0), chorus(3, 1))));
        run(&mut s, "mixer.moveEffect", json!({"insert": 3, "slot": 1, "to": 0}));
        run(&mut s, "mixer.moveInsert", json!({"insert": 3, "to": 1}));
        assert_eq!(link(&s), Some(((7, 0), chorus(1, 0))));
        run(&mut s, "mixer.addInsert", json!({"after": 0}));
        assert_eq!(link(&s), Some(((8, 0), chorus(2, 0))));
        // Copied and pasted it drives the same thing; a chorus replaced by a flanger keeps the parameter of that name.
        run(&mut s, "mixer.copyEffect", json!({"insert": 8, "slot": 0}));
        run(&mut s, "mixer.replaceEffect", json!({"insert": 2, "slot": 0, "kind": "flanger"}));
        assert_eq!(link(&s), Some(((8, 0), chorus(2, 0))), "depth is the flanger's second parameter too");
        // The target goes: the link is cleared, the controller stays. One undo step brings both back.
        run(&mut s, "mixer.removeEffect", json!({"insert": 2, "slot": 0}));
        assert_eq!(link(&s), Some(((8, 0), None)));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(link(&s), Some(((8, 0), chorus(2, 0))));
        run(&mut s, "mixer.removeInsert", json!({"insert": 2}));
        assert_eq!(link(&s), Some(((7, 0), None)));
        // What the copy drove is gone by now: pasted, it drives nothing. Nor does the effect that replaces a controller.
        run(&mut s, "mixer.pasteEffect", json!({"insert": 3}));
        assert_eq!(s.project.mixer[3].effects.last().map(|fx| (fx.plugin.kind.id(), fx.link.clone())), Some(("peak-controller", None)));
        let pasted = s.project.mixer[3].effects.len() - 1;
        run(&mut s, "mixer.removeEffect", json!({"insert": 3, "slot": pasted}));
        run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "target": {"type": "channel-volume", "channel": 2}}));
        run(&mut s, "mixer.replaceEffect", json!({"insert": 7, "slot": 0, "kind": "gate"}));
        assert!(s.project.mixer[7].effects[0].link.is_none());
        run(&mut s, "edit.undo", json!({}));

        // A channel is a target like any other, and goes like any other.
        assert_eq!(link(&s), Some(((7, 0), Some(Target::ChannelVolume { channel: 2 }))));
        run(&mut s, "channel.remove", json!({"channel": 1}));
        assert_eq!(link(&s), Some(((7, 0), None)));

        // "Link to…": the controller waits, and the next parameter that is tweaked is its target
        // (not a knob or the switch of its own, and not the tempo), as one undo step of its own.
        assert_eq!(run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "learn": true})), json!({"waiting": true}));
        assert_eq!(s.inspect()["controllers"]["linking"], json!([7, 0]));
        run(&mut s, "mixer.effect", json!({"insert": 7, "slot": 0, "param": "base", "value": 0.5}));
        run(&mut s, "mixer.effect", json!({"insert": 7, "slot": 0, "enabled": false}));
        run(&mut s, "mixer.effect", json!({"insert": 7, "slot": 0, "enabled": true}));
        run(&mut s, "transport.tempo", json!({"bpm": 120}));
        assert_eq!((s.controllers.linking, link(&s)), (Some((7, 0)), Some(((7, 0), None))));
        run(&mut s, "mixer.set", json!({"insert": 3, "volume": 0.9}));
        assert_eq!((s.controllers.linking, link(&s)), (None, Some(((7, 0), Some(Target::InsertVolume { insert: 3 })))));
        assert_eq!(s.history().0.last(), Some(&"Link controller"));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((link(&s), s.project.mixer[3].volume), (Some(((7, 0), None)), 0.9));
        run(&mut s, "edit.redo", json!({}));
        // Without a target it takes the last tweaked parameter; waiting is called off, and so is the link.
        run(&mut s, "mixer.set", json!({"insert": 5, "pan": 0.5}));
        run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0}));
        assert_eq!(link(&s), Some(((7, 0), Some(Target::InsertPan { insert: 5 }))));
        run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "learn": true}));
        assert_eq!(run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "learn": false})), json!({"waiting": false}));
        run(&mut s, "mixer.set", json!({"insert": 3, "volume": 0.5}));
        assert_eq!(link(&s), Some(((7, 0), Some(Target::InsertPan { insert: 5 }))));
        assert_eq!(run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "clear": true})), json!({"linked": false}));
        assert_eq!(link(&s), Some(((7, 0), None)));
        // A copy of its track drives the same control.
        run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "target": {"type": "insert-volume", "insert": 3}}));
        run(&mut s, "mixer.duplicate", json!({"insert": 7, "to": 9}));
        let volume = Some(Target::InsertVolume { insert: 3 });
        assert_eq!(s.project.mixer[9].effects.first().map(|fx| (fx.plugin.kind.id(), fx.link.clone())), Some(("peak-controller", volume.clone())));
        assert_eq!(s.project.mixer[7].effects[0].link, volume, "the original keeps its own");
        // What drove an effect of the track copied over goes, in the copy as anywhere else.
        run(&mut s, "mixer.addEffect", json!({"insert": 9, "kind": "chorus"}));
        run(&mut s, "mixer.linkEffect", json!({"insert": 7, "slot": 0, "target": {"type": "effect-param", "insert": 9, "slot": 1, "param": 1}}));
        run(&mut s, "mixer.duplicate", json!({"insert": 7, "to": 9}));
        assert_eq!((s.project.mixer[7].effects[0].link.clone(), s.project.mixer[9].effects[0].link.clone()), (None, None));
    }

    #[test]
    fn a_saved_track_state_keeps_its_controllers_link_and_drives_the_target_where_it_is_loaded() {
        use loopcraft_audio::{PlayMode, render_offline};
        use loopcraft_dsp::AudioBuffer;
        use loopcraft_project::{Channel, Note, PluginKind, STEP, Target, peak_controller as pk};
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        // A kick on every beat into track 1, whose Peak Controller mutes it and ducks the held pad on track 2.
        let mut s = Session::default();
        let project = s.edit();
        project.tempo = 120.0;
        let beats = (0..4).map(|beat| Note { start: beat * 4 * STEP, ..Note::default() }).collect();
        let kick = project.channels[0].id;
        project.channels[0].insert = 1;
        project.patterns[0].notes.insert(kick, beats);
        let pad = project.add_channel(Channel { plugin: loopcraft_project::Plugin::new(PluginKind::TripleOsc), insert: 2, ..Channel::default() }).unwrap();
        let pad_id = project.channels[pad].id;
        project.patterns[0].notes.insert(pad_id, vec![Note { len: 16 * STEP, ..Note::default() }]);
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "peak-controller"}));
        for (param, value) in [(pk::ATTACK, 1.0), (pk::RELEASE, 60.0), (pk::BASE, 0.8), (pk::AMOUNT, -1.0), (pk::MUTE, 1.0)] {
            s.edit().mixer[1].effects[0].plugin.set(param, value);
        }
        run(&mut s, "mixer.linkEffect", json!({"insert": 1, "slot": 0, "target": {"type": "insert-volume", "insert": 2}}));

        let dir = std::env::temp_dir().join(format!("loopcraft-mixer-link-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = run(&mut s, "mixer.saveState", json!({"insert": 1, "path": dir.join("kick").to_str().unwrap()}))["path"].as_str().unwrap().to_string();
        let saved = std::fs::read_to_string(&path).unwrap();
        assert!(saved.contains("insert-volume"), "the file holds the link: {saved}");

        // The track is cleared and the kick goes to track 3, where the state is loaded.
        run(&mut s, "mixer.reset", json!({"insert": 1}));
        s.edit().channels[0].insert = 3;
        let energy =
            |out: &AudioBuffer, from: f64, to: f64| out.channels[0][(from * 44100.0) as usize..(to * 44100.0) as usize].iter().map(|x| x * x).sum::<f32>();
        let play = |s: &Session| render_offline(s.project.clone(), s.bank(), 44100, PlayMode::Pattern(0), 0.25);
        assert_eq!(run(&mut s, "mixer.loadState", json!({"insert": 3, "path": path})), json!({"effects": 1, "warnings": []}));
        assert_eq!(s.project.mixer[3].effects[0].link, Some(Target::InsertVolume { insert: 2 }));
        let ducked = play(&s);
        // The same, but unlinked: the kick is muted all the same, and the pad plays untouched.
        run(&mut s, "mixer.linkEffect", json!({"insert": 3, "slot": 0, "clear": true}));
        let alone = play(&s);
        run(&mut s, "edit.undo", json!({}));
        assert!(energy(&alone, 0.02, 0.07) > 0.1, "the pad is heard");
        for beat in 0..4 {
            let t = f64::from(beat) * 0.5;
            assert!(energy(&ducked, t + 0.02, t + 0.07) * 4.0 < energy(&alone, t + 0.02, t + 0.07), "ducked on beat {beat}");
            assert!(energy(&ducked, t + 0.44, t + 0.49) > energy(&alone, t + 0.44, t + 0.49) * 0.7, "back up before beat {}", beat + 1);
        }

        // In a project without the track it drove, it loads unlinked and says so.
        let mut other = Session::default();
        other.edit().mixer.truncate(2);
        let loaded = run(&mut other, "mixer.loadState", json!({"insert": 1, "path": path}));
        assert_eq!((loaded["effects"].as_u64(), other.project.mixer[1].effects[0].link.clone()), (Some(1), None));
        let warnings = loaded["warnings"].as_array().cloned().unwrap_or_default();
        assert!(warnings.len() == 1 && warnings[0].as_str().is_some_and(|w| w.contains("Peak Controller") && w.contains("unlinked")), "{warnings:?}");

        // A state that drove a channel the project lacks loads the same way.
        let channel = dir.join("channel.loopmix");
        let state = json!({"effects": [{"plugin": {"kind": "peak-controller"}, "link": {"type": "channel-volume", "channel": 999}}, {"plugin": {"kind": "reverb"}, "link": {"type": "insert-volume", "insert": 2}}]});
        std::fs::write(&channel, state.to_string()).unwrap();
        let loaded = run(&mut s, "mixer.loadState", json!({"insert": 4, "path": channel.to_str().unwrap()}));
        assert_eq!(loaded["warnings"].as_array().map(Vec::len), Some(1), "{loaded}");
        let links: Vec<_> = s.project.mixer[4].effects.iter().map(|fx| fx.link.clone()).collect();
        assert_eq!(links, [None, None], "only a controller has a link");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_envelope_controller_is_set_and_linked_by_the_commands_a_peak_controller_is() {
        use loopcraft_project::{PluginKind, Target, envelope_controller as ev};
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "envelope-controller"}));
        // Its parameters by the ids of its table, and its presets.
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "decay", "value": 321.0}));
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "trigger", "value": 1.0}));
        let plugin = |s: &Session| s.project.mixer[2].effects[0].plugin.clone();
        assert_eq!((plugin(&s).kind, plugin(&s).get(ev::DECAY), plugin(&s).get(ev::TRIGGER)), (PluginKind::EnvelopeController, 321.0, 1.0));
        let listed = run(&mut s, "preset.list", json!({"kind": "envelope-controller"}));
        assert!(listed.as_array().is_some_and(|presets| presets.len() >= 4), "{listed}");
        run(&mut s, "preset.apply", json!({"insert": 2, "slot": 0, "name": "Filter Pluck"}));
        assert_eq!(plugin(&s).get(ev::SUSTAIN), 0.0);
        // Linked like a Peak Controller, to anything but the tempo.
        let linked = run(&mut s, "mixer.linkEffect", json!({"insert": 2, "slot": 0, "target": {"type": "insert-volume", "insert": 3}}));
        assert_eq!((linked["linked"].as_bool(), s.project.mixer[2].effects[0].link.clone()), (Some(true), Some(Target::InsertVolume { insert: 3 })));
        assert!(s.execute("mixer.linkEffect", &json!({"insert": 2, "slot": 0, "target": {"type": "tempo"}})).is_err());
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "reverb"}));
        assert!(s.execute("mixer.linkEffect", &json!({"insert": 2, "slot": 1, "target": {"type": "insert-volume", "insert": 3}})).is_err());
    }

    #[test]
    fn an_envelope_controller_keeps_its_channel_as_the_rack_is_edited() {
        use loopcraft_project::envelope_controller as ev;
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        for _ in 0..3 {
            run(&mut s, "channel.add", json!({"kind": "triple-osc"}));
        }
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "envelope-controller"}));
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "channel", "value": 2.0}));
        let id = s.project.channels[1].id;
        // The number it shows, and the channel that is there.
        let set = |s: &Session| s.project.mixer[2].effects[0].plugin.get(ev::CHANNEL);
        let named = |s: &Session| s.project.channels.get((set(s) as usize).wrapping_sub(1)).map(|ch| ch.id);
        let last = s.project.channels.len() - 1;
        for (command, params) in [
            ("channel.move", json!({"channel": 1, "to": last})),
            ("channel.moveUp", json!({"channel": last})),
            ("channel.clone", json!({"channel": 0})),
            ("channel.add", json!({"kind": "triple-osc", "at": 0})),
            ("channel.remove", json!({"channel": 0})),
        ] {
            run(&mut s, command, params.clone());
            assert_eq!(named(&s), Some(id), "after {command} {params}: set to {}", set(&s));
        }
        // Undo puts back the number it had with the rack it had.
        let before = set(&s);
        run(&mut s, "channel.move", json!({"channel": 0, "to": 3}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((set(&s), named(&s)), (before, Some(id)));
        // Its channel deleted, it is set to none, and stays so as others move.
        let at = set(&s) as usize - 1;
        run(&mut s, "channel.remove", json!({"channel": at}));
        assert_eq!(set(&s), 0.0);
        run(&mut s, "channel.move", json!({"channel": 0, "to": 2}));
        assert_eq!(set(&s), 0.0);
    }

    #[test]
    fn an_automation_clip_of_an_envelope_controllers_channel_follows_the_rack_and_reaches_any_row() {
        use loopcraft_project::{AutoPoint, AutomationClip, Channel, CurveMode, MAX_CHANNELS, Target, envelope_controller as ev};
        let mut s = Session::default();
        let run = |s: &mut Session, id: &str, p: Value| s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"));
        run(&mut s, "mixer.addEffect", json!({"insert": 2, "kind": "envelope-controller"}));
        // Two clips over rows 1 to 3: one holds row 1 up to the next point, the other is a
        // straight line, whose middle is row 2.
        let target = Target::EffectParam { insert: 2, slot: 0, param: ev::CHANNEL };
        let scale = s.project.automation_scale(&target).unwrap_or_else(|| panic!("no scale"));
        for mode in [CurveMode::Hold, CurveMode::Single] {
            let points = vec![AutoPoint { mode, ..AutoPoint::at(0, scale.level(1.0)) }, AutoPoint::at(96, scale.level(3.0))];
            s.edit().automation.push(AutomationClip { target: target.clone(), points, ..AutomationClip::default() });
        }
        for min_row in [1.0, 3.0] {
            let points = vec![AutoPoint::at(0, 0.0), AutoPoint::at(96, 1.0)];
            s.edit().automation.push(AutomationClip {
                target: target.clone(),
                min: scale.level(min_row),
                max: scale.level(1.0),
                points,
                ..AutomationClip::default()
            });
        }
        let ids = |s: &Session| s.project.channels.iter().map(|ch| ch.id).collect::<Vec<_>>();
        // The channel clip `clip` picks at `tick`, by its id.
        let picks = |s: &Session, clip: usize, tick: f64| {
            let row = scale.units(s.project.automation[clip].value_at(tick, s.project.tempo).unwrap_or(0.0)).round() as usize;
            s.project.channels.get(row.wrapping_sub(1)).map(|ch| ch.id)
        };
        let was = ids(&s);
        let ranged = |s: &Session| [picks(s, 2, 48.0), picks(s, 3, 0.0), picks(s, 3, 96.0)];
        let ranged_before = ranged(&s);
        assert_eq!(ranged_before, [Some(was[0]), Some(was[2]), Some(was[0])]);
        let picked = |s: &Session| [picks(s, 0, 0.0), picks(s, 0, 48.0), picks(s, 0, 96.0), picks(s, 1, 0.0), picks(s, 1, 48.0), picks(s, 1, 96.0)];
        assert_eq!(picked(&s), [Some(was[0]), Some(was[0]), Some(was[2]), Some(was[0]), Some(was[1]), Some(was[2])]);
        // Row 3 moves to the bottom and a channel comes in at the top: every point picks the channel
        // it did, and so does a held stretch; a straight line passes the rows as they are now.
        let last = s.project.channels.len() - 1;
        run(&mut s, "channel.move", json!({"channel": 2, "to": last}));
        run(&mut s, "channel.add", json!({"kind": "triple-osc", "at": 0}));
        let now = ids(&s);
        assert_eq!(ranged(&s), ranged_before);
        let [held_start, held_middle, held_end, start, middle, end] = picked(&s);
        assert_eq!((held_start, held_middle, held_end, start, end), (Some(was[0]), Some(was[0]), Some(was[2]), Some(was[0]), Some(was[2])));
        let middle_row = now.iter().position(|id| Some(*id) == middle).map(|at| at + 1);
        let (first_row, last_row) = (now.iter().position(|id| *id == was[0]), now.iter().position(|id| *id == was[2]));
        let halfway = first_row.zip(last_row).map(|(a, b)| ((a + 1 + b + 1) as f32 / 2.0).round() as usize);
        assert!(middle_row.is_some() && middle_row == halfway, "{middle_row:?} {halfway:?}");

        // Rows far past the old reach (65,536) are picked exactly, by command and by curve, up to
        // the last row a rack holds.
        let far = 70_001usize;
        let first = s.project.channels.iter().map(|ch| ch.id).max().unwrap_or(0) + 1;
        let extra = (0..far - s.project.channels.len()).map(|n| Channel { id: first + n as u32, ..Channel::default() });
        s.edit().channels.extend(extra);
        run(&mut s, "mixer.effect", json!({"insert": 2, "slot": 0, "param": "channel", "value": far}));
        assert_eq!(s.project.mixer[2].effects[0].plugin.get(ev::CHANNEL), far as f32);
        assert_eq!(ev::MAX_CHANNEL, MAX_CHANNELS as f32);
        for row in [far as f32, ev::MAX_CHANNEL - 1.0, ev::MAX_CHANNEL] {
            assert_eq!(scale.units(scale.level(row)), row, "row {row}");
        }
        // And no row is made that it cannot reach: whatever adds channels asks for room for all
        // of them first, and adds none when they do not fit.
        let room = MAX_CHANNELS - far;
        assert!(s.project.has_room_for_channels(room) && !s.project.has_room_for_channels(room + 1) && !s.project.has_room_for_channels(usize::MAX));
        assert!(crate::commands::room_in_rack(&s, room).is_ok());
        let undo = s.undo.len();
        assert!(matches!(crate::commands::room_in_rack(&s, room + 1), Err(Error::BadParam(_))));
        assert_eq!((s.project.channels.len(), s.undo.len()), (far, undo), "nothing is edited");
    }

    #[test]
    fn solo_alone_and_the_layout() {
        let mut s = Session::default();
        let solos = |s: &Session| s.project.mixer.iter().enumerate().filter(|(_, ins)| ins.solo).map(|(i, _)| i).collect::<Vec<_>>();
        s.execute("mixer.set", &json!({"insert": 2, "solo": true})).unwrap();
        assert_eq!(s.execute("mixer.soloOnly", &json!({"insert": 3})).unwrap(), json!({"solo": true}));
        assert_eq!(solos(&s), [3]);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(solos(&s), [2], "one undo step");
        s.insert = 2;
        assert_eq!(s.execute("mixer.soloOnly", &json!({})).unwrap(), json!({"solo": false}));
        assert!(solos(&s).is_empty() && s.execute("mixer.soloOnly", &json!({"insert": 0})).is_err());

        let layout = |s: &mut Session, p: Value| s.execute("mixer.layout", &p).map(|out| out["layout"].clone());
        assert_eq!(s.inspect()["view"]["mixer_layout"], "compact");
        assert_eq!(
            (layout(&mut s, json!({})), layout(&mut s, json!({})), layout(&mut s, json!({}))),
            (Ok(json!("wide")), Ok(json!("large")), Ok(json!("compact")))
        );
        assert_eq!(layout(&mut s, json!({"layout": "large"})), Ok(json!("large")));
        assert!(layout(&mut s, json!({"layout": "huge"})).is_err() && s.view.mixer_layout == MixerLayout::Large);
    }

    #[test]
    fn a_bus_solos_with_its_sources_and_destinations_in_one_undo_step() {
        use loopcraft_audio::{PlayMode, render_offline};
        let mut s = Session::default();
        // Channels 0 and 1 play into inserts 1 and 2, which feed only bus 3; 3 feeds only insert 4.
        // Channel 2 plays into insert 5, straight to the master. Channel 3 plays into insert 6,
        // which only keys the compressor on bus 3.
        for (channel, insert) in [(0, 1), (1, 2), (2, 5), (3, 6)] {
            s.execute("channel.set", &json!({"channel": channel, "insert": insert})).unwrap();
            s.execute("channel.step", &json!({"channel": channel, "step": 0})).unwrap();
        }
        for (insert, to) in [(1, 3), (2, 3), (3, 4)] {
            s.execute("mixer.routeTo", &json!({"insert": insert, "to": to})).unwrap();
        }
        s.execute("mixer.route", &json!({"insert": 6, "to_master": false})).unwrap();
        s.execute("mixer.sidechain", &json!({"insert": 6, "to": 3, "on": true})).unwrap();
        let mut keyed = Plugin::new(PluginKind::Compressor);
        // Threshold, ratio, attack, release, detector: sidechain.
        assert!([(0, -30.0), (1, 20.0), (2, 1.0), (3, 40.0), (5, 1.0)].into_iter().all(|(i, v)| keyed.set(i, v)));
        s.edit().mixer[3].effects = vec![EffectSlot { plugin: keyed, ..EffectSlot::default() }];
        s.execute("mixer.set", &json!({"insert": 7, "solo": true, "muted": true})).unwrap();
        let solos = |s: &Session| s.project.mixer.iter().enumerate().filter(|(_, ins)| ins.solo).map(|(i, _)| i).collect::<Vec<_>>();
        let before = s.project.mixer.clone();

        assert_eq!(s.execute("mixer.soloRouted", &json!({"insert": 3})).unwrap(), json!({"solo": true}));
        assert_eq!(solos(&s), [1, 2, 3, 4, 6], "the sidechain source stays in, the other solo is left out");
        assert!((1..=4).all(|i| s.project.insert_audible(i)) && !s.project.insert_audible(5));
        // Both sources reach the master through insert 4, the key still drives the compressor and
        // insert 5 is silent: the same as no solo with insert 5 muted. Without either source, or
        // the key, or with everything playing, it is not the same.
        let render = |muted: &[usize]| {
            let mut p = (*s.project).clone();
            for (i, ins) in p.mixer.iter_mut().enumerate() {
                (ins.solo, ins.muted) = (false, ins.muted || muted.contains(&i));
            }
            render_offline(std::sync::Arc::new(p), s.bank(), 22050, PlayMode::Pattern(0), 0.2).channels
        };
        let soloed = render_offline(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), 0.2);
        assert!(soloed.peak() > 0.01);
        assert_eq!(soloed.channels, render(&[5]));
        assert_ne!(soloed.channels, render(&[]));
        assert_ne!(soloed.channels, render(&[1, 5]), "insert 1 is heard");
        assert_ne!(soloed.channels, render(&[2, 5]), "insert 2 is heard");
        assert_ne!(soloed.channels, render(&[5, 6]), "the key ducks the bus");

        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project.mixer, before, "one undo: the old solo, the sends and the mutes as they were");
        // Again on the same track (the selection here) ends the solo; the master is refused.
        s.execute("mixer.soloRouted", &json!({"insert": 3})).unwrap();
        s.insert = 3;
        assert_eq!(s.execute("mixer.soloRouted", &json!({})).unwrap(), json!({"solo": false}));
        assert!(solos(&s).is_empty() && s.execute("mixer.soloRouted", &json!({"insert": 0})).is_err());
        // From a source: its destinations down to the master, not the other source.
        s.execute("mixer.soloRouted", &json!({"insert": 1})).unwrap();
        assert_eq!(solos(&s), [1, 3, 4]);
    }

    #[test]
    fn a_loop_already_in_the_file_does_not_hang_the_check() {
        let mut s = Session::default();
        let mixer = &mut s.edit().mixer;
        mixer[1].sends = vec![Send { to: 2, level: 1.0, ..Send::default() }, Send { to: 999, level: 1.0, ..Send::default() }];
        mixer[2].sends = vec![Send { to: 1, level: 1.0, ..Send::default() }];
        send(&mut s, 3, 1, 1.0).unwrap();
        assert!(send(&mut s, 2, 3, 1.0).is_err());
    }

    #[test]
    fn a_slot_that_is_no_index_names_no_effect() {
        let mut s = Session::default();
        for kind in ["reverb", "delay"] {
            s.execute("mixer.addEffect", &json!({"insert": 1, "kind": kind})).unwrap();
        }
        s.execute("mixer.copyEffect", &json!({"insert": 1, "slot": 1})).unwrap();
        let before = s.project.clone();
        for slot in [json!(-1), json!(-0.5), json!(0.9), json!("0")] {
            for (id, p) in [
                ("mixer.removeEffect", json!({"insert": 1, "slot": slot})),
                ("mixer.effect", json!({"insert": 1, "slot": slot, "mix": 0.2})),
                ("mixer.moveEffect", json!({"insert": 1, "slot": slot, "to": 1})),
                ("mixer.replaceEffect", json!({"insert": 1, "slot": slot, "kind": "chorus"})),
                ("mixer.pasteEffect", json!({"insert": 1, "slot": slot})),
                ("mixer.copyEffect", json!({"insert": 1, "slot": slot})),
            ] {
                assert!(s.execute(id, &p).is_err(), "{id} {p}");
            }
        }
        assert_eq!(s.project, before, "the first effect was taken for a slot that names none");
        // A whole number written with a fraction part is still that slot.
        s.execute("mixer.removeEffect", &json!({"insert": 1, "slot": 1.0})).unwrap();
        assert_eq!(s.project.mixer[1].effects.len(), 1);
    }
}
