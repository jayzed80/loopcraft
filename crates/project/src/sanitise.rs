//! What a loaded project is held to. A file is whatever a disk, a hand or another program made of
//! it: [`Project::sanitise`] runs on every load, repairs what is out of range, drops what names
//! things the project does not have, and says what it did. The same pass defines what the
//! commands must keep true: on a project they made it finds nothing to do.

use std::collections::{BTreeMap, BTreeSet};

use crate::hosted::{MAX_NAME, MAX_STATE};
use crate::{Arrangement, Insert, MASTER_PITCH, MarkerKind, Pattern, Plugin, PluginKind, Project, TEMPO_RANGE, TRACK_H, TRACK_HEIGHT, Target, Tick};
use crate::{
    BEAT_UNITS, CLIP_FINE, CLIP_STRETCH, CLIP_TRANSPOSE, Channel, ChannelSettings, ClipSource, LFO_BEAT_RANGE, LFO_HZ_RANGE, MAX_PATTERN_BARS, MAX_STEPS,
    PITCH_BEND, PITCH_RANGE,
};

/// The file format this build writes. A file from a later one loads with a warning: what this
/// build does not know of it is left out.
pub const VERSION: u32 = 3;
/// The last tick anything lies at or lasts for: half the range, so a start plus a length never overflows.
pub const MAX_TICK: Tick = u32::MAX / 2;
/// Arrangements a project holds at most.
pub const MAX_ARRANGEMENTS: usize = 64;
/// Playlist tracks an arrangement holds at most.
pub const MAX_TRACKS: usize = 500;
/// Channels the channel rack holds at most: the furthest row a number in a plugin's parameter
/// (an Envelope Controller's channel) names exactly, and further than any rack goes.
pub const MAX_CHANNELS: usize = 1 << 24;
/// Mixer tracks a project holds at most, the master included.
pub const MAX_INSERTS: usize = 126;
/// Effect slots per mixer track.
pub const MAX_EFFECTS: usize = 25;
/// The most points an automation curve holds.
pub const MAX_POINTS: usize = 1 << 14;
/// The most controller links a project holds.
pub const MAX_LINKS: usize = 256;
/// The most controls the control surface holds.
pub const MAX_SURFACE: usize = 128;
/// The longest name of a control of the control surface, in characters.
pub const MAX_SURFACE_NAME: usize = 64;
/// The longest path of a pad's file, in bytes: longer than a file system takes.
pub const MAX_PATH: usize = 4096;
/// The range of an audio clip's own gain, in decibels.
pub const CLIP_GAIN_DB: (f32, f32) = (-48.0, 24.0);

/// What a pass repaired: each kind of repair once, with how often it was made.
#[derive(Default)]
struct Report(BTreeMap<&'static str, usize>);

impl Report {
    fn say(&mut self, what: &'static str, times: usize) {
        if times > 0 {
            *self.0.entry(what).or_default() += times;
        }
    }

    /// Holds a number to its range; one that is no number becomes `default`.
    fn float(&mut self, value: &mut f32, (min, max): (f32, f32), default: f32, what: &'static str) {
        let fixed = if value.is_finite() { value.clamp(min, max) } else { default };
        // (No number equals nothing, itself included.)
        if fixed != *value {
            *value = fixed;
            self.say(what, 1);
        }
    }

    fn tick(&mut self, value: &mut Tick, min: Tick, what: &'static str) {
        let fixed = (*value).clamp(min, MAX_TICK);
        self.say(what, usize::from(std::mem::replace(value, fixed) != fixed));
    }

    fn keep<T>(&mut self, list: &mut Vec<T>, what: &'static str, keep: impl FnMut(&T) -> bool) {
        let before = list.len();
        list.retain(keep);
        self.say(what, before - list.len());
    }

    fn cap<T>(&mut self, list: &mut Vec<T>, max: usize, what: &'static str) {
        self.say(what, list.len().saturating_sub(max));
        list.truncate(max);
    }

    fn plugin(&mut self, plugin: &mut Plugin) {
        plugin.params.truncate(plugin.kind.params().len());
        for i in 0..plugin.params.len() {
            let fixed = plugin.get(i);
            if let Some(value) = plugin.params.get_mut(i).filter(|value| **value != fixed) {
                *value = fixed;
                self.say("a plugin parameter out of its range was brought into it", 1);
            }
        }
        for path in plugin.samples.iter_mut().filter(|path| path.len() > MAX_PATH) {
            path.clear();
            self.say("a pad's file path too long to be one was dropped", 1);
        }
        // Only the Drum Pads have a file per pad, at most one for each, and none past the last that names one.
        let pads = if plugin.kind == PluginKind::DrumPads { crate::drum_pads::PADS } else { 0 };
        let named = plugin.samples.iter().take(pads).rposition(|path| !path.is_empty()).map_or(0, |last| last + 1);
        self.cap(&mut plugin.samples, named, "a pad file that belongs to no pad was dropped");
        let hosts = matches!(plugin.kind, PluginKind::HostedInstrument | PluginKind::HostedEffect);
        if !hosts && plugin.hosted.take().is_some() {
            self.say("a built-in plugin that also named an installed one was left built-in", 1);
        }
        if let Some(hosted) = plugin.hosted.as_deref_mut() {
            if hosted.path.len() > MAX_PATH {
                hosted.path.clear();
                self.say("a plugin file path too long to be one was dropped", 1);
            }
            for text in [&mut hosted.id, &mut hosted.name, &mut hosted.vendor] {
                if text.len() > MAX_NAME {
                    let cut = (0..=MAX_NAME).rev().find(|&at| text.is_char_boundary(at)).unwrap_or(0);
                    text.truncate(cut);
                    self.say("a plugin's id, name or vendor too long to be one was shortened", 1);
                }
            }
            if hosted.state.len() > MAX_STATE {
                hosted.state.clear();
                self.say("a plugin's saved state past the most a project keeps was dropped: it starts from its defaults", 1);
            }
        }
    }

    fn settings(&mut self, settings: &mut ChannelSettings) {
        for (i, field) in ChannelSettings::FIELDS.iter().enumerate() {
            let was = (field.get)(settings);
            let mut value = was;
            self.float(&mut value, (field.desc.min, field.desc.max), field.desc.default, "a channel setting out of its range was brought into it");
            if value != was {
                settings.set_at(i, value);
            }
        }
    }

    fn mixer(&mut self, mixer: &mut Vec<Insert>) {
        if mixer.is_empty() {
            mixer.push(Insert::default());
            self.say("the mixer had no master track: one was added", 1);
        }
        self.cap(mixer, MAX_INSERTS, "a mixer track past the most a project holds was dropped");
        let inserts = mixer.len();
        for (i, insert) in mixer.iter_mut().enumerate() {
            self.float(&mut insert.volume, (0.0, 2.0), 1.0, "a mixer level out of its range was brought into it");
            self.float(&mut insert.pan, (-1.0, 1.0), 0.0, "a pan out of its range was brought into it");
            self.float(&mut insert.width, (0.0, 2.0), 1.0, "a stereo width out of its range was brought into it");
            self.keep(&mut insert.effects, "an effect slot that held an instrument was dropped", |slot| !slot.plugin.kind.is_generator());
            self.cap(&mut insert.effects, MAX_EFFECTS, "an effect past the most a mixer track holds was dropped");
            for slot in &mut insert.effects {
                self.float(&mut slot.mix, (0.0, 1.0), 1.0, "an effect mix out of its range was brought into it");
                self.plugin(&mut slot.plugin);
            }
            let mut seen = BTreeSet::new();
            self.keep(&mut insert.sends, "a send to nowhere was dropped", |send| i != 0 && send.to != i && send.to < inserts && seen.insert(send.to));
            for send in &mut insert.sends {
                self.float(&mut send.level, (0.0, 1.0), 1.0, "a send level out of its range was brought into it");
            }
        }
        // A send that leads back to where it starts would feed a track into itself.
        for from in 0..inserts {
            let loops: Vec<usize> =
                mixer.get(from).map_or(&[][..], |insert| &insert.sends).iter().map(|send| send.to).filter(|to| reaches(mixer, *to, from)).collect();
            if let Some(insert) = mixer.get_mut(from) {
                self.keep(&mut insert.sends, "a send that made a feedback loop was dropped", |send| !loops.contains(&send.to));
            }
        }
    }

    fn channels(&mut self, channels: &mut [Channel], inserts: usize) {
        let mut ids = BTreeSet::new();
        let mut next = channels.iter().map(|c| c.id).max().unwrap_or(0);
        for channel in channels.iter_mut() {
            if !ids.insert(channel.id) {
                next = next.saturating_add(1);
                channel.id = next;
                ids.insert(next);
                self.say("a channel that shared its id with another got one of its own", 1);
            }
            let defaults = Channel::default();
            self.float(&mut channel.volume, (0.0, 1.0), defaults.volume, "a channel level out of its range was brought into it");
            self.float(&mut channel.pan, (-1.0, 1.0), 0.0, "a pan out of its range was brought into it");
            self.float(&mut channel.pitch, (-PITCH_RANGE, PITCH_RANGE), 0.0, "a channel pitch out of its range was brought into it");
            if channel.insert >= inserts {
                channel.insert = 0;
                self.say("a channel routed to a mixer track that is not there goes to the master", 1);
            }
            if !channel.plugin.kind.is_generator() {
                channel.plugin = Plugin::new(PluginKind::Sampler);
                self.say("a channel that held an effect as its instrument got an empty sampler", 1);
            }
            self.plugin(&mut channel.plugin);
            self.settings(&mut channel.settings);
        }
        for channel in channels.iter_mut() {
            let (own, mut seen) = (channel.id, BTreeSet::new());
            self.keep(&mut channel.settings.layer, "a layer entry that named no other channel was dropped", |id| {
                *id != own && ids.contains(id) && seen.insert(*id)
            });
        }
    }

    /// At least one arrangement and no more than the most, the current one among them, its place
    /// keeping only its name (what it holds is the playlist's).
    fn arrangements(&mut self, project: &mut Project) {
        if project.arrangements.is_empty() {
            project.arrangements.push(Arrangement { name: "Arrangement 1".into(), ..Arrangement::default() });
            self.say("the project had no arrangement: its playlist became one", 1);
        }
        self.cap(&mut project.arrangements, MAX_ARRANGEMENTS, "an arrangement past the most a project holds was dropped");
        let last = project.arrangements.len() - 1;
        if project.arrangement > last {
            project.arrangement = last;
            self.say("the current arrangement was none the project has: the playlist became its last", 1);
        }
        if let Some(kept) = project.arrangements.get_mut(project.arrangement).filter(|a| !a.is_empty()) {
            *kept = Arrangement { name: std::mem::take(&mut kept.name), ..Arrangement::default() };
            self.say("the current arrangement held a second playlist besides the one shown: it was dropped", 1);
        }
    }

    fn patterns(&mut self, patterns: &mut Vec<Pattern>, ids: &BTreeSet<u32>) {
        if patterns.is_empty() {
            patterns.push(Pattern::default());
            self.say("the project had no pattern: an empty one was added", 1);
        }
        for pattern in patterns {
            let before = pattern.notes.len();
            pattern.notes.retain(|id, _| ids.contains(id));
            self.say("the notes of a channel that is not there were dropped", before - pattern.notes.len());
            if pattern.bars > MAX_PATTERN_BARS {
                pattern.bars = MAX_PATTERN_BARS;
                self.say("a pattern length past the longest was shortened to it", 1);
            }
            for note in pattern.notes.values_mut().flatten() {
                self.tick(&mut note.start, 0, "a note past the end of time was moved to it");
                self.tick(&mut note.len, 1, "a note length out of its range was brought into it");
                if note.key > 127 {
                    note.key = 127;
                    self.say("a note above the highest key was moved to it", 1);
                }
                if note.color >= crate::NOTE_COLORS {
                    note.color = crate::NOTE_COLORS - 1;
                    self.say("a note colour past the last was brought to it", 1);
                }
                self.float(&mut note.vel, (0.0, 1.0), 0.78, "a note velocity out of its range was brought into it");
                self.float(&mut note.pan, (-1.0, 1.0), 0.0, "a pan out of its range was brought into it");
                self.float(&mut note.fine, (-100.0, 100.0), 0.0, "a note's fine pitch out of its range was brought into it");
                self.float(&mut note.cutoff, (-1.0, 1.0), 0.0, "a note's filter cutoff out of its range was brought into it");
                self.float(&mut note.resonance, (-1.0, 1.0), 0.0, "a note's filter resonance out of its range was brought into it");
                self.float(&mut note.release, (-1.0, 1.0), 0.0, "a note's release out of its range was brought into it");
            }
        }
    }
}

/// Whether the sends lead from `from` to `goal`.
fn reaches(mixer: &[Insert], from: usize, goal: usize) -> bool {
    let (mut seen, mut open) = (BTreeSet::new(), vec![from]);
    while let Some(i) = open.pop() {
        if i == goal {
            return true;
        }
        if seen.insert(i) {
            open.extend(mixer.get(i).map_or(&[][..], |insert| &insert.sends).iter().map(|send| send.to));
        }
    }
    false
}

impl Project {
    /// Brings a loaded project into the state every command expects and keeps: numbers inside
    /// their ranges (no number at all becomes the default), lists inside their limits, nothing
    /// that names a channel, pattern, track, mixer track, effect or automation clip the project
    /// does not have. Returns what it changed, for the user to read; nothing for a sound project.
    pub fn sanitise(&mut self) -> Vec<String> {
        let mut r = Report::default();
        let newer = (self.version > VERSION).then(|| {
            format!("the file was written by a newer LoopCraft (format {}, this one writes {VERSION}): what this one does not know was left out", self.version)
        });
        if self.version < 2 {
            // Format 1 named a send by its place among its track's sends: before any send is
            // dropped below, that becomes the track the send goes to (nowhere, for no send).
            let mixer = &self.mixer;
            let by_place = |target: &mut Target| {
                let Target::SendLevel { insert, to } = target else { return 0 };
                let goes = mixer.get(*insert).and_then(|insert| insert.sends.get(*to)).map_or(usize::MAX, |send| send.to);
                usize::from(std::mem::replace(to, goes) != goes)
            };
            let moved = self.automation.iter_mut().map(|clip| &mut clip.target).chain(self.controllers.iter_mut().map(|link| &mut link.target)).map(by_place);
            r.say("what drove a send by its place among the sends now names the track the send goes to", moved.sum());
        }
        self.version = VERSION;
        r.float(&mut self.tempo, TEMPO_RANGE, 130.0, "the tempo was out of its range and was brought into it");
        r.float(&mut self.swing, (0.0, 1.0), 0.0, "the swing was out of its range and was brought into it");
        r.float(&mut self.master_pitch, (-MASTER_PITCH, MASTER_PITCH), 0.0, "the master pitch was out of its range and was brought into it");
        if !(1..=32).contains(&self.beats_per_bar) || !BEAT_UNITS.contains(&self.beat_unit) {
            (self.beats_per_bar, self.beat_unit) = (self.beats_per_bar.clamp(1, 32), if BEAT_UNITS.contains(&self.beat_unit) { self.beat_unit } else { 4 });
            r.say("the time signature was none the project can keep and was brought to the nearest", 1);
        }
        r.mixer(&mut self.mixer);
        r.cap(&mut self.channels, MAX_CHANNELS, "a channel past the most the rack holds was dropped");
        r.channels(&mut self.channels, self.mixer.len());
        let given = self.give_uids(0);
        r.say("a hosted plugin without a copy of its own got one", given);
        let ids: BTreeSet<u32> = self.channels.iter().map(|c| c.id).collect();
        r.patterns(&mut self.patterns, &ids);

        // Automation clips and controller links whose target is gone go; the playlist clips of
        // the automation clips that stay follow them to their new places.
        let driven: Vec<bool> = self.automation.iter().map(|clip| self.automation_scale(&clip.target).is_some()).collect();
        let mut next = 0;
        let places: Vec<Option<usize>> = driven.iter().map(|kept| kept.then(|| (next, next += 1).0)).collect();
        let mut kept = driven.iter();
        r.keep(&mut self.automation, "an automation clip that drove nothing the project has was dropped", |_| kept.next() == Some(&true));
        for clip in &mut self.automation {
            r.cap(&mut clip.points, MAX_POINTS, "an automation point past the most a curve holds was dropped");
            for point in &mut clip.points {
                r.tick(&mut point.tick, 0, "an automation point past the end of time was moved to it");
                r.float(&mut point.value, (0.0, 1.0), 0.0, "an automation level out of its range was brought into it");
                r.float(&mut point.tension, (-1.0, 1.0), 0.0, "an automation tension out of its range was brought into it");
                r.say("an automation stretch with more steps than the most was held to it", usize::from(point.steps > MAX_STEPS));
                point.steps = point.steps.min(MAX_STEPS);
            }
            if !clip.points.is_sorted_by_key(|point| point.tick) {
                clip.points.sort_by_key(|point| point.tick);
                r.say("automation points out of order were sorted", 1);
            }
            r.float(&mut clip.min, (0.0, 1.0), 0.0, "an automation minimum out of range was brought into it");
            r.float(&mut clip.max, (0.0, 1.0), 1.0, "an automation maximum out of range was brought into it");
            let lfo = &mut clip.lfo;
            r.float(&mut lfo.beats, LFO_BEAT_RANGE, 1.0, "an LFO setting out of its range was brought into it");
            r.float(&mut lfo.hz, LFO_HZ_RANGE, 2.0, "an LFO setting out of its range was brought into it");
            r.float(&mut lfo.depth, (0.0, 1.0), 0.5, "an LFO setting out of its range was brought into it");
            r.float(&mut lfo.phase, (0.0, 1.0), 0.0, "an LFO setting out of its range was brought into it");
        }
        let links: Vec<bool> =
            self.controllers.iter().map(|link| link.channel < 16 && link.cc <= PITCH_BEND && self.automation_scale(&link.target).is_some()).collect();
        let mut kept = links.iter();
        r.keep(&mut self.controllers, "a controller link to nothing the project has was dropped", |_| kept.next() == Some(&true));
        r.cap(&mut self.controllers, MAX_LINKS, "a controller link past the most a project holds was dropped");
        // A control of the surface stays when what it moved is gone, linked to nothing.
        let gone: Vec<bool> = self.surface.iter().map(|c| c.target.as_ref().is_some_and(|target| self.automation_scale(target).is_none())).collect();
        for (control, _) in self.surface.iter_mut().zip(&gone).filter(|(_, gone)| **gone) {
            control.target = None;
            r.say("a control of the control surface that moved nothing the project has was unlinked", 1);
        }
        r.cap(&mut self.surface, MAX_SURFACE, "a control past the most the control surface holds was dropped");
        for control in self.surface.iter_mut().filter(|c| c.name.chars().count() > MAX_SURFACE_NAME) {
            control.name = control.name.chars().take(MAX_SURFACE_NAME).collect();
            r.say("the name of a control of the control surface was cut to the longest it can be", 1);
        }
        // A link is a controller's, and to something the project has.
        let linked = |slot: &crate::EffectSlot| slot.plugin.kind.controller().is_some() && slot.link.as_ref().is_some_and(|target| self.can_link(target));
        let dead: Vec<bool> = self.mixer.iter().flat_map(|insert| &insert.effects).map(|slot| slot.link.is_some() && !linked(slot)).collect();
        for (slot, _) in self.mixer.iter_mut().flat_map(|insert| &mut insert.effects).zip(&dead).filter(|(_, dead)| **dead) {
            slot.link = None;
            r.say("a controller's link to nothing the project has was cleared", 1);
        }

        r.arrangements(self);
        // Every arrangement's playlist is held to the same, each in turn where the current one's is.
        self.playlist(&mut r, &places, &ids);
        let current = self.arrangement;
        for i in (0..self.arrangements.len()).filter(|i| *i != current) {
            self.swap_playlist(i);
            self.playlist(&mut r, &places, &ids);
            self.swap_playlist(i);
        }
        newer.into_iter().chain(r.0.into_iter().map(|(what, times)| if times == 1 { what.to_string() } else { format!("{what} ({times} times)") })).collect()
    }

    /// The tracks, clips and markers of the playlist: what [`Project::sanitise`] holds every
    /// arrangement to. `places` are where the automation clips that stay went, by their old place.
    fn playlist(&mut self, r: &mut Report, places: &[Option<usize>], ids: &BTreeSet<u32>) {
        r.cap(&mut self.tracks, MAX_TRACKS, "a playlist track past the most a project holds was dropped");
        let inserts = self.mixer.len();
        for track in &mut self.tracks {
            r.float(&mut track.height, TRACK_HEIGHT, TRACK_H, "a playlist track's height out of its range was brought into it");
            if track.insert.take_if(|insert| *insert >= inserts).is_some() {
                r.say("a playlist track linked to a mixer track that is not there was unlinked", 1);
            }
        }
        r.say(
            "a group of playlist tracks that had none, apart from its others, or the id of another was repaired",
            crate::settle_groups(&mut self.tracks, &mut self.track_groups),
        );
        let (tracks, patterns) = (self.tracks.len(), self.patterns.len());
        for clip in &mut self.clips {
            if let ClipSource::Automation { index } = &mut clip.source {
                // A place that is not there stays one that is not: the clip goes below.
                *index = places.get(*index).copied().flatten().unwrap_or(usize::MAX);
            }
        }
        r.keep(&mut self.clips, "a playlist clip of a track, pattern, channel or automation clip that is not there was dropped", |clip| {
            clip.track < tracks
                && match clip.source {
                    ClipSource::Pattern { index } => index < patterns,
                    ClipSource::Audio { channel } => ids.contains(&channel),
                    ClipSource::Automation { index } => index != usize::MAX,
                }
        });
        for clip in &mut self.clips {
            for (tick, min) in [
                (&mut clip.start, 0),
                (&mut clip.len, 1),
                (&mut clip.offset, 0),
                (&mut clip.audio.fade_in, 0),
                (&mut clip.audio.fade_out, 0),
                (&mut clip.audio.fade_out_past, 0),
            ] {
                r.tick(tick, min, "a playlist clip's position or length out of its range was brought into it");
            }
            r.float(&mut clip.audio.gain, CLIP_GAIN_DB, 0.0, "a clip gain out of its range was brought into it");
            let pitch = "a clip's stretch or pitch out of its range was brought into it";
            r.float(&mut clip.audio.stretch, CLIP_STRETCH, 1.0, pitch);
            r.float(&mut clip.audio.transpose, (-CLIP_TRANSPOSE, CLIP_TRANSPOSE), 0.0, pitch);
            r.float(&mut clip.audio.fine, (-CLIP_FINE, CLIP_FINE), 0.0, pitch);
        }
        for marker in &mut self.markers {
            r.tick(&mut marker.tick, 0, "a marker past the end of time was moved to it");
            if marker.kind == MarkerKind::Jump {
                r.tick(&mut marker.to, 0, "a marker past the end of time was moved to it");
            } else if std::mem::take(&mut marker.to) != 0 {
                r.say("a marker that jumps nowhere lost the place it named", 1);
            }
        }
        if !self.markers.is_sorted_by_key(|marker| marker.tick) {
            self.markers.sort_by_key(|marker| marker.tick);
            r.say("markers out of order were sorted", 1);
        }
        r.say("a change of time signature that was off the bar line, doubled or none the project can keep was repaired", self.settle_signatures());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AutomationClip, Clip, EffectSlot, Note, Target};

    #[test]
    fn a_sound_project_is_left_as_it_is_and_an_older_one_only_gets_the_version() {
        let mut p = Project::default();
        let before = p.clone();
        assert!(p.sanitise().is_empty() && p == before);
        let mut old: Project = serde_json::from_str(r#"{"tempo": 90, "channels": [{"name": "X"}]}"#).unwrap();
        assert_eq!((old.version, old.sanitise(), old.version), (0, Vec::new(), VERSION));
        let mut newer = Project { version: VERSION + 1, ..Project::default() };
        assert!(newer.sanitise()[0].contains("newer LoopCraft") && newer.version == VERSION);
    }

    #[test]
    fn damaged_stereo_width_is_repaired_before_saving() {
        let mut file = serde_json::to_value(Project::default()).unwrap();
        file["mixer"][0]["width"] = serde_json::json!(1e40);
        let mut project: Project = serde_json::from_str(&file.to_string()).unwrap();
        assert_eq!(project.sanitise(), ["a stereo width out of its range was brought into it"]);
        let saved = serde_json::to_string(&project).unwrap();
        let mut reopened: Project = serde_json::from_str(&saved).unwrap();
        assert_eq!(reopened.mixer[0].width, 1.0);
        assert!(reopened.sanitise().is_empty());
    }

    #[test]
    fn numbers_that_are_none_and_names_of_nothing_are_repaired_once_and_for_all() {
        let mut p = Project::default();
        // What no file can hold but memory can: every kind of float that is no number.
        (p.tempo, p.swing, p.channels[0].volume, p.channels[1].settings.porta, p.mixer[0].volume) =
            (f32::NAN, f32::INFINITY, f32::NAN, f32::NEG_INFINITY, f32::NAN);
        p.master_pitch = f32::NAN;
        p.channels[2].plugin.params[0] = f32::NAN;
        p.patterns[0]
            .notes
            .insert(1, vec![Note { vel: f32::NAN, pan: f32::INFINITY, fine: f32::NAN, cutoff: 3.0, resonance: f32::NAN, color: 200, ..Note::default() }]);
        p.mixer[1].effects.push(EffectSlot { mix: f32::NAN, ..EffectSlot::default() });
        p.automation.push(AutomationClip { target: Target::EffectMix { insert: 1, slot: 0 }, ..AutomationClip::default() });
        p.automation.push(AutomationClip { target: Target::EffectMix { insert: 1, slot: 5 }, ..AutomationClip::default() });
        p.automation.push(AutomationClip { target: Target::Tempo, ..AutomationClip::default() });
        let clip = |index| Clip {
            track: 0,
            start: 0,
            len: 96,
            offset: 0,
            source: ClipSource::Automation { index },
            muted: false,
            group: 0,
            audio: Default::default(),
        };
        p.clips = vec![clip(0), clip(1), clip(2), clip(3)];
        let said = p.sanitise();
        assert!(said.len() >= 8, "{said:?}");
        assert_eq!(
            (p.tempo, p.swing, p.channels[0].volume, p.channels[1].settings.porta, p.mixer[0].volume),
            (130.0, 0.0, Channel::default().volume, 0.0, 1.0)
        );
        assert_eq!(p.master_pitch, 0.0);
        let note = &p.patterns[0].notes[&1][0];
        assert_eq!((note.cutoff, note.resonance, note.color), (1.0, 0.0, 15));
        // The clips of the automation clips that stayed follow them to their new places.
        assert_eq!(p.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>(), [ClipSource::Automation { index: 0 }, ClipSource::Automation { index: 1 }]);
        assert_eq!(p.automation[1].target, Target::Tempo);
        // It saves, loads back as itself, and there is nothing left to repair.
        let saved = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<Project>(&saved).unwrap(), p);
        assert_eq!(p.sanitise(), Vec::<String>::new());
    }

    #[test]
    fn every_arrangement_is_held_to_what_the_playlist_is() {
        let clip = |track, index| Clip {
            track,
            start: u32::MAX,
            len: 0,
            offset: 0,
            source: ClipSource::Pattern { index },
            muted: false,
            group: 0,
            audio: Default::default(),
        };
        let marker = |tick, kind, to| crate::Marker { tick, kind, to, ..crate::Marker::default() };
        let stored = Arrangement {
            name: "B".into(),
            tracks: vec![crate::Track::default(); 2],
            clips: vec![clip(0, 0), clip(1, 9), clip(5, 0)],
            markers: vec![marker(900, MarkerKind::Jump, u32::MAX), marker(10, MarkerKind::Pause, 7)],
            ..Arrangement::default()
        };
        let mut p = Project { arrangements: vec![Arrangement { name: "A".into(), ..stored.clone() }, stored], arrangement: 7, ..Project::default() };
        let said = p.sanitise();
        // The current one is the last there is; what its place held besides its name goes.
        assert_eq!((p.arrangement, &p.arrangements[1].name, p.arrangements[1].clips.len()), (1, &"B".to_string(), 0), "{said:?}");
        let kept = &p.arrangements[0];
        assert_eq!(kept.clips.iter().map(|c| (c.track, c.start, c.len)).collect::<Vec<_>>(), [(0, MAX_TICK, 1)], "{said:?}");
        assert_eq!(kept.markers.iter().map(|m| (m.tick, m.to)).collect::<Vec<_>>(), [(10, 0), (900, MAX_TICK)], "only a jump names where it goes");
        assert!(said.iter().any(|s| s.contains("second playlist")) && said.iter().any(|s| s.contains("jumps nowhere")), "{said:?}");
        assert_eq!(p.sanitise(), Vec::<String>::new());
        // None at all: the playlist is the one; too many: the last go.
        let mut p = Project { arrangements: Vec::new(), ..Project::default() };
        assert_eq!((p.sanitise().len(), p.arrangements.len()), (1, 1));
        p.arrangements = vec![Arrangement::default(); MAX_ARRANGEMENTS + 3];
        assert_eq!((p.sanitise().len(), p.arrangements.len()), (1, MAX_ARRANGEMENTS));
    }

    #[test]
    fn a_file_that_named_sends_by_their_place_names_them_by_where_they_go() {
        let old = r#"{"version": 1,
            "mixer": [{}, {"sends": [{"to": 9, "level": 1}, {"to": 3, "level": 0.5}, {"to": 2, "level": 0.5}]}, {}, {}],
            "automation": [{"target": {"type": "send-level", "insert": 1, "send": 1}}, {"target": {"type": "send-level", "insert": 1, "send": 2}},
                           {"target": {"type": "send-level", "insert": 1, "send": 0}}, {"target": {"type": "send-level", "insert": 1, "send": 7}}],
            "controllers": [{"channel": 0, "cc": 1, "target": {"type": "send-level", "insert": 1, "send": 2}}]}"#;
        let mut p: Project = serde_json::from_str(old).unwrap();
        let said = p.sanitise();
        // The send to nowhere goes, and with it what drove it and what drove no send at all: the rest keep their own.
        let send = |to| Target::SendLevel { insert: 1, to };
        assert_eq!(p.automation.iter().map(|clip| clip.target.clone()).collect::<Vec<_>>(), [send(3), send(2)], "{said:?}");
        assert_eq!((p.controllers[0].target.clone(), p.version), (send(2), VERSION));
        assert!(said.iter().any(|what| what.contains("names the track the send goes to")), "{said:?}");
        // Written in this format it is read as it is: nothing moves twice.
        let saved = serde_json::to_string(&p).unwrap();
        assert!(saved.contains(r#"{"type":"send-level","insert":1,"to":3}"#) && !saved.contains(r#""send":"#), "{saved}");
        let mut again: Project = serde_json::from_str(&saved).unwrap();
        assert_eq!((again.sanitise(), &again), (Vec::new(), &p));
    }

    #[test]
    fn a_playlist_track_linked_to_a_mixer_track_that_is_not_there_is_unlinked() {
        let mut p = Project::default();
        let last = p.mixer.len() - 1;
        p.tracks[0].insert = Some(last);
        p.tracks[1].insert = Some(last + 1);
        let linked = crate::Track { insert: Some(999), ..crate::Track::default() };
        p.arrangements.push(Arrangement { name: "B".into(), tracks: vec![linked], ..Arrangement::default() });
        assert_eq!(p.sanitise(), ["a playlist track linked to a mixer track that is not there was unlinked (2 times)"]);
        let links = |tracks: &[crate::Track]| tracks.iter().map(|track| track.insert).collect::<Vec<_>>();
        assert_eq!((links(&p.tracks[..2]), links(&p.arrangements[1].tracks)), (vec![Some(last), None], vec![None]));
        // Only a linked track writes the link.
        let saved = serde_json::to_value(&p).unwrap();
        assert_eq!(saved["tracks"].as_array().unwrap().iter().filter(|track| track.get("insert").is_some()).count(), 1);
    }

    #[test]
    fn a_link_stays_with_a_peak_controller_that_has_something_to_drive() {
        let mut p = Project::default();
        let slot = |kind, link| EffectSlot { plugin: Plugin::new(kind), link: Some(link), ..EffectSlot::default() };
        let volume = |insert| Target::InsertVolume { insert };
        p.mixer[1].effects =
            vec![slot(PluginKind::PeakController, volume(2)), slot(PluginKind::PeakController, volume(999)), slot(PluginKind::PeakController, Target::Tempo)];
        p.mixer[2].effects = vec![slot(PluginKind::Reverb, volume(2))];
        assert_eq!(p.sanitise(), ["a controller's link to nothing the project has was cleared (3 times)"]);
        let links: Vec<_> = p.mixer.iter().flat_map(|insert| &insert.effects).map(|slot| slot.link.clone()).collect();
        assert_eq!(links, [Some(volume(2)), None, None, None]);
        // The link is part of the file, and a slot without one writes nothing of it.
        let saved = serde_json::to_string(&p).unwrap();
        assert_eq!((saved.matches(r#""link":"#).count(), serde_json::from_str::<Project>(&saved).unwrap() == p), (1, true));
    }

    #[test]
    fn a_surface_control_keeps_its_place_when_what_it_moved_is_gone() {
        let file = r#"{"surface": [{"kind": "slider", "name": "Air", "target": {"type": "insert-volume", "insert": 3}},
                                   {"kind": "button", "name": "Gone", "target": {"type": "insert-volume", "insert": 999}},
                                   {"name": "Bare"}]}"#;
        let mut p: Project = serde_json::from_str(file).unwrap();
        p.surface[2].name = "x".repeat(MAX_SURFACE_NAME + 5);
        p.surface.extend(std::iter::repeat_n(crate::SurfaceControl::default(), MAX_SURFACE));
        let said = p.sanitise();
        assert_eq!(said.len(), 3, "{said:?}");
        let kept: Vec<_> = p.surface.iter().take(3).map(|c| (c.kind, c.target.clone())).collect();
        assert_eq!(
            kept,
            [(crate::ControlKind::Slider, Some(Target::InsertVolume { insert: 3 })), (crate::ControlKind::Button, None), (crate::ControlKind::Knob, None)]
        );
        assert_eq!((p.surface.len(), p.surface[2].name.chars().count()), (MAX_SURFACE, MAX_SURFACE_NAME));
        assert_eq!(p.sanitise(), Vec::<String>::new());
    }
}
