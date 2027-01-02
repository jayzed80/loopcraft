//! Arrangement commands: working on playlist clips as blocks of song, time markers, and tidying
//! the channel list.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use loopcraft_project::{
    AudioProps, AutomationClip, Clip, ClipSource, MAX_TICK, Marker, MarkerKind, PPQ, Project, Tick, Track, TrackGroup, Untrimmed, settle_groups,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::commands::{Command, channel_ids, cmd, fits_track, flag, index, missing, need, need_index, notes_mut, num, rack_full, text, tick, toggle};
use crate::steps::{MANY, each, targets};
use crate::{COMMANDS as ALL, Error, Result, Session};

/// The playlist's time selection and tool, and what the zoom commands ask of the playlist.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    /// Pattern indexes selected together in the picker. None follows the active placement pattern.
    #[serde(skip)]
    pub pattern_picks: Option<Vec<usize>>,
    /// The selected stretch of the song (start, end) in ticks: what the time commands work on.
    pub time: Option<(Tick, Tick)>,
    /// The stretch of the song a zoom command wants on screen, until the playlist takes it.
    #[serde(skip)]
    pub show: Option<(Tick, Tick)>,
    /// What the pointer does on the grid.
    pub tool: crate::views::Tool,
    /// Whether the lane of the tempo curve and the signature changes shows under the ruler.
    pub tempo_lane: bool,
    /// Step drawing: the pencil's drag through an automation clip's curve writes a point on each
    /// grid line it crosses (Shift: holds with jumps) instead of moving the clip.
    pub step_draw: bool,
    /// Stretch mode: dragging either edge of an audio clip stretches it instead of trimming.
    pub stretch_mode: bool,
    /// The playlist track that is armed for recording: audio takes go to it.
    /// shortcut: a place, not the track itself: inserting, deleting or moving a track above it
    /// leaves the light where it was. Follow the track if arming is ever kept with the project.
    pub armed: Option<usize>,
    /// What clips snap to here; `None` follows the toolbar's snap ([`crate::View::snap`]).
    pub snap: Option<crate::views::Snap>,
}

impl State {
    /// What is the user's and not the project's or a window's: it stays when those go.
    pub(crate) fn kept(&self) -> State {
        State { tool: self.tool, tempo_lane: self.tempo_lane, step_draw: self.step_draw, stretch_mode: self.stretch_mode, snap: self.snap, ..State::default() }
    }
}

/// Clips cut or copied in the playlist, their starts counted from the start of what was copied,
/// and how long that was.
#[derive(Default)]
pub struct Clipboard {
    clips: Vec<Clip>,
    len: Tick,
    /// The project they were copied in. Clips name their pattern or automation clip by its place
    /// in the project, which may be another by the time they are pasted: see [`relocate`].
    from: Option<Arc<Project>>,
    /// The files of that project, which tell it from another song once it is opened again: the one
    /// it was copied in and those it was saved to since, the first time or as another.
    paths: Vec<String>,
    /// Equal patterns may be removed independently. Their session IDs follow reordering and undo.
    pattern_ids: Arc<crate::patterns::PatternIds>,
}

/// What a copied clip played in the project `then`, found in the project as it is `now`; `None`
/// when it is gone since. A pattern or an automation clip is the one in its old place if that one
/// is unchanged, else its equal wherever that is by now, else (none came or went, and the one in
/// its place is `alike`) the one in its place, edited since. In another song (not the `same_song`)
/// what has its place or its id is something else: there only its equal will do, and for an audio
/// clip the sampler with its id if that plays the same sample.
/// shortcut: one that was edited and has moved since is taken for gone; give patterns and
/// automation clips ids of their own if that is ever met.
fn relocate(then: &Project, now: &Project, same_song: bool, source: &ClipSource) -> Option<ClipSource> {
    fn find<T: PartialEq>(then: &[T], now: &[T], i: usize, alike: impl Fn(&T, &T) -> bool) -> Option<usize> {
        // What was not there when it was copied has not gone since.
        let (Some(was), is) = (then.get(i), now.get(i)) else { return Some(i) };
        let edited = || is.filter(|is| then.len() == now.len() && alike(was, is)).map(|_| i);
        if is == Some(was) { Some(i) } else { now.iter().position(|other| other == was).or_else(edited) }
    }
    if std::ptr::eq(then, now) {
        return Some(source.clone());
    }
    fn plugin(project: &Project, id: u32) -> Option<&loopcraft_project::Plugin> {
        project.channels.iter().find(|c| c.id == id).map(|c| &c.plugin)
    }
    fn effect(project: &Project, insert: usize, slot: usize) -> Option<&loopcraft_project::Plugin> {
        project.mixer.get(insert)?.effects.get(slot).map(|e| &e.plugin)
    }
    // Another song's plugin in the same place is the same instrument or effect: its kind, its files,
    // the installed plugin it hosts and, for a sampler, the take it plays of its file.
    let same = |was: Option<&loopcraft_project::Plugin>, is: Option<&loopcraft_project::Plugin>| match (was, is) {
        (Some(was), Some(is)) => {
            let region = |p: &loopcraft_project::Plugin| (p.kind == loopcraft_project::PluginKind::Sampler).then(|| loopcraft_project::sampler::regions(p).0);
            let hosted = |p: &loopcraft_project::Plugin| p.hosted.as_ref().map(|h| (h.format, h.id.clone()));
            // A SoundFont channel plays the instrument it selects of its file.
            let preset = |p: &loopcraft_project::Plugin| {
                (p.kind == loopcraft_project::PluginKind::SoundFont).then(|| p.get(loopcraft_project::soundfont::PRESET).to_bits())
            };
            // A Slicer's keys play the slices its settings cut, and each pad of Drum Pads its region, either way.
            let cuts = |p: &loopcraft_project::Plugin| -> Vec<u32> {
                use loopcraft_project::{PluginKind, drum_pads, slicer};
                match p.kind {
                    PluginKind::Slicer => [slicer::MODE, slicer::SLICES, slicer::SENSITIVITY].map(|i| p.get(i).to_bits()).to_vec(),
                    PluginKind::DrumPads => (0..drum_pads::PADS)
                        .flat_map(|pad| [drum_pads::START, drum_pads::END, drum_pads::REVERSE].map(|i| p.get(pad * drum_pads::STRIDE + i).to_bits()))
                        .collect(),
                    _ => Vec::new(),
                }
            };
            was.kind == is.kind
                && was.sample == is.sample
                && was.samples == is.samples
                && was.part == is.part
                && hosted(was) == hosted(is)
                && region(was) == region(is)
                && preset(was) == preset(is)
                && cuts(was) == cuts(is)
        }
        (was, is) => was.is_none() && is.is_none(),
    };
    let channel = |id: u32| same_song || same(plugin(then, id), plugin(now, id));
    // The channels a note on channel `id` plays: it and the unmuted ones layered under it, each as
    // often and as deep as the renderer visits them.
    fn layered(project: &Project, id: u32) -> Vec<u32> {
        let mut ids = Vec::new();
        if let Some(index) = project.channels.iter().position(|c| c.id == id) {
            loopcraft_audio::channel::layers(&project.channels, index, |_, ch| ids.push(ch.id));
        }
        ids
    }
    let plays = |id: u32| {
        same_song || {
            let ids = layered(now, id);
            channel(id) && ids == layered(then, id) && ids.iter().all(|&id| channel(id))
        }
    };
    Some(match *source {
        ClipSource::Pattern { index } => {
            let index = find(&then.patterns, &now.patterns, index, |a, b| same_song && (a.name == b.name || a.notes == b.notes))?;
            // Its notes play on the channels with their ids and those layered under them.
            let notes = now.patterns.get(index).map(|p| p.notes.keys().all(|&id| plays(id)));
            (notes != Some(false)).then_some(ClipSource::Pattern { index })?
        }
        ClipSource::Automation { index } => {
            let index = find(&then.automation, &now.automation, index, |a, b| same_song && a.target == b.target)?;
            use loopcraft_project::Target;
            // Its curve drives what has its target's place there.
            let drives = now.automation.get(index).is_none_or(|clip| match clip.target {
                Target::ChannelVolume { channel: id }
                | Target::ChannelPan { channel: id }
                | Target::ChannelParam { channel: id, .. }
                | Target::ChannelPitch { channel: id }
                | Target::ChannelSetting { channel: id, .. }
                | Target::ChannelPluginParam { channel: id, .. } => channel(id),
                Target::EffectParam { insert, slot, .. }
                | Target::EffectPluginParam { insert, slot, .. }
                | Target::EffectMix { insert, slot }
                | Target::EffectEnabled { insert, slot } => same_song || same(effect(then, insert, slot), effect(now, insert, slot)),
                // A send feeds the other track's audio, or its sidechain.
                Target::SendLevel { insert, to } => {
                    let send = |project: &Project| project.mixer.get(insert).and_then(|i| i.sends.iter().find(|send| send.to == to)).map(|send| send.sidechain);
                    same_song || send(then) == send(now)
                }
                _ => true,
            });
            drives.then_some(ClipSource::Automation { index })?
        }
        // A channel that took a removed sampler's id may be another instrument: an audio clip plays a
        // sampler, or what its channel was when it was copied.
        ClipSource::Audio { channel } => match (plugin(then, channel), plugin(now, channel)) {
            (was, Some(is)) => {
                let plays_it = is.kind == loopcraft_project::PluginKind::Sampler || was.is_some_and(|was| was.kind == is.kind);
                plays_it && (same_song || was.is_some_and(|was| same(Some(was), Some(is))))
            }
            (was, None) => was.is_none(),
        }
        .then(|| source.clone())?,
    })
}

pub use loopcraft_project::MAX_TRACKS;
const TIME: &str = "start?, end? (ticks; the time selection when omitted)";

pub(crate) const SNAP_PARAMS: &str =
    "snap (auto|sixthstep|quarterstep|thirdstep|halfstep|step|sixthbeat|quarterbeat|thirdbeat|halfbeat|beat|bar|none, or null for Main)";

pub(crate) fn set_snap(local: &mut Option<crate::views::Snap>, p: &Value) -> Result<Value> {
    let snap = p.get("snap").ok_or_else(|| Error::BadParam(SNAP_PARAMS.into()))?;
    *local = match snap {
        Value::Null => None,
        Value::String(_) => Some(crate::views::Snap::deserialize(snap).map_err(|_| Error::BadParam(SNAP_PARAMS.into()))?),
        _ => return Err(Error::BadParam(SNAP_PARAMS.into())),
    };
    Ok(json!({"snap": local}))
}

pub const COMMANDS: &[Command] = &[
    cmd("playlist.snap", "Playlist snap", "", "", SNAP_PARAMS, |s, p| set_snap(&mut s.view.arrange.snap, p)),
    cmd("playlist.duplicateClip", "Duplicate clip", "", "", "clip, start? (defaults to its end), track? (defaults to its track)", duplicate_clip),
    cmd("playlist.sliceClip", "Slice clip", "", "", "clip, tick (song position inside the clip)", slice_clip),
    cmd(
        "playlist.moveClips",
        "Move clips",
        "",
        "",
        "clips (indexes), dstart? (ticks), dtrack? (tracks); the group keeps its shape. inSight? (as the playlist: a folded group's tracks are out of reach)",
        move_clips,
    ),
    cmd(
        "playlist.quantizeClips",
        "Quantize clips",
        "",
        "Shift+Q",
        "clips (indexes; each start goes to the playlist snap's nearest line by itself, keeping its length, offset and track); zoom? (the playlist's points a tick, which Line's grid follows; else beats)",
        quantize_clips,
    ),
    cmd("playlist.removeClips", "Delete clips", "", "", "clips (indexes); alone? (only these, not the rest of their clip groups)", remove_clips),
    cmd(
        "playlist.duplicateClips",
        "Duplicate clips",
        "",
        "",
        "clips (indexes; the copies land the time selection's length later, else just after the group's span)",
        duplicate_clips,
    ),
    cmd(
        "playlist.muteClips",
        "Mute clips",
        "",
        "",
        "clips (indexes), muted? (toggles when omitted), alone? (only these, not the rest of their clip groups)",
        mute_clips,
    ),
    cmd(
        "playlist.makeUnique",
        "Make clip unique",
        "",
        "",
        "clip (it gets its own copy of its pattern, its audio channel or its automation curve)",
        make_unique,
    ),
    cmd(
        "playlist.duplicateUnique",
        "Duplicate clip as unique",
        "",
        "",
        "clip (a pattern clip), start? (ticks), track? (the clip's own when omitted): the copy plays its own copy of the pattern, with the clip's trim",
        duplicate_unique,
    ),
    cmd("playlist.soloTrack", "Solo playlist track", "", "", "track (mutes every other track; again unmutes them all)", solo_track),
    cmd("transport.loop", "Set loop region", "", "", "start, end (ticks; song mode loops over the region)", set_loop),
    cmd("transport.clearLoop", "Clear loop region", "", "", "", clear_loop),
    cmd("playlist.insertSpace", "Insert space", "", "", "tick, len (everything from tick on moves later; a clip across tick is cut there)", |s, p| {
        shift(s, p, true)
    }),
    cmd(
        "playlist.deleteSpace",
        "Delete space",
        "",
        "",
        "tick, len (what lies in the range goes, clips across its edges are cut there; the rest closes up)",
        |s, p| shift(s, p, false),
    ),
    cmd(
        "playlist.selectTime",
        "Select time",
        "",
        "",
        "start, end (ticks; neither clears the selection) or marker (from that time marker to the next, or to the song end)",
        select_time,
    ),
    cmd(
        "playlist.selectSpan",
        "Select the time of the clips",
        "",
        "",
        "clips? (indexes: from the earliest start to the latest end), else start, end (ticks: the range in sight)",
        select_span,
    ),
    cmd("playlist.cutTime", "Cut time", "", "", TIME, |s, p| take_time(s, p, true, true)),
    cmd("playlist.copyTime", "Copy time", "", "", TIME, |s, p| take_time(s, p, true, false)),
    cmd("playlist.deleteTime", "Delete time", "", "", TIME, |s, p| take_time(s, p, false, true)),
    cmd("playlist.pasteTime", "Paste time", "", "", "at? (ticks; the start of the time selection, else the playhead; what follows moves later)", paste_time),
    cmd("playlist.insertSilence", "Insert silence", "", "", TIME, |s, p| insert_silence(s, p, false)),
    cmd(
        "playlist.insertTime",
        "Insert time",
        "",
        "",
        "start?, end? (ticks; the time selection when omitted; the clips from start on move later by its length, a clip across start stays whole)",
        |s, p| insert_silence(s, p, true),
    ),
    cmd("playlist.loopSelection", "Loop the time selection", "", "", TIME, |s, p| {
        time_range(s, p).and_then(|(start, end)| set_loop(s, &json!({"start": start, "end": end})))
    }),
    cmd("playlist.markTime", "Add markers at the time selection's ends", "", "", TIME, mark_time),
    cmd("playlist.selectStacked", "Select stacked clips", "", "", "", |s, _| Ok(select_excess(s, true))),
    cmd("playlist.selectOverlapping", "Select overlapping clips", "", "", "", |s, _| Ok(select_excess(s, false))),
    cmd("playlist.selectClipsInTime", "Select clips in the time selection", "", "", TIME, select_clips_in_time),
    cmd("playlist.copyClips", "Copy clips", "", "", "clips (indexes)", |s, p| copy_clips(s, p, false)),
    cmd("playlist.cutClips", "Cut clips", "", "", "clips (indexes)", |s, p| copy_clips(s, p, true)),
    cmd(
        "playlist.pasteClips",
        "Paste clips",
        "",
        "",
        "at? (ticks; the playhead when omitted), track? (where the topmost clip lands; its own when omitted), inSight? (refused when a clip would land on a folded group's track)",
        paste_clips,
    ),
    cmd("playlist.insertTrack", INSERT_TRACK, "", "", "track (the new, empty track takes this place; later ones move down)", insert_track),
    cmd("playlist.deleteTrack", DELETE_TRACK, "", "", "track (its clips go with it; later tracks move up)", delete_track),
    cmd("playlist.moveTrack", MOVE_TRACK, "", "", "track, to (index; its clips move with it)", move_track),
    cmd(
        "playlist.groupTracks",
        "Group tracks",
        "",
        "",
        "from, to (the first and the last track of the run; a track in another group leaves it), name?, group? (id: the run joins that group, next to its tracks)",
        group_tracks,
    ),
    cmd("playlist.ungroupTracks", "Ungroup tracks", "", "", "group (id; its tracks stay where they are)", ungroup_tracks),
    cmd(
        "playlist.trackGroup",
        "Track group settings",
        "",
        "",
        "group (id), name?, color? (#rrggbb), folded? (its tracks hidden; their clips still play), muted? (its tracks silent)",
        track_group,
    ),
    cmd("playlist.zoomFit", "Zoom to fit the song", "", "Ctrl+Shift+F", "", zoom_fit),
    cmd("playlist.zoomSelection", "Zoom to selection", "", "Ctrl+Shift+E", "clips? (indexes; the time selection when omitted)", zoom_selection),
    cmd(
        "marker.add",
        "Add time marker",
        "",
        "Alt+T",
        "tick? (the playhead when omitted), name? (a signature marker's is its signature, '7/8'), kind? (plain|loop|end|signature|jump|pause|stop|record|skip), \
         to? (where a jump marker goes on, in ticks), numerator?, denominator?",
        marker_add,
    ),
    cmd(
        "marker.set",
        "Change time marker",
        "",
        "",
        "marker, name?, tick?, kind? (plain|loop|end|signature|jump|pause|stop|record|skip), to? (where a jump marker goes on, in ticks), numerator? (1–32), \
         denominator? (1, 2, 4, 8, 16 or 32): a signature marker goes to the nearest bar line, and the ones after it move on to their next bar line when the bars \
         before them change; the jumps to a marker that moves follow it",
        marker_set,
    ),
    cmd(
        "marker.signature",
        "Add time signature change",
        "",
        "Shift+Alt+T",
        "tick? or bar? (1 = the first, as the ruler counts; the playhead when both are omitted), numerator (1–32), denominator? (1, 2, 4, 8, 16 or 32; the one in \
         force there), or name ('7/8'): from the nearest bar line on the song is in that signature; it replaces a change already there, and at the start of the \
         song it is the project's own signature",
        marker_signature,
    ),
    cmd(
        "playlist.timeSignature",
        "Time signature for the selection",
        "",
        "",
        "start?, end? (ticks; the time selection when omitted), numerator (1–32), denominator? (1, 2, 4, 8, 16 or 32), or name ('7/8'): the selection, from \
         and to its nearest bar lines, takes that signature. The preceding signature resumes at the end unless a change is already there.",
        signature_time,
    ),
    cmd("marker.remove", "Delete time marker", "", "", "marker", marker_remove),
    cmd("marker.next", "Jump to next marker", "", "Alt+Right", "", |s, _| to_marker(s, &json!({"delta": 1}))),
    cmd("marker.prev", "Jump to previous marker", "", "Alt+Left", "", |s, _| to_marker(s, &json!({"delta": -1}))),
    cmd("transport.toMarker", "Jump to marker", "", "", "delta (1 = next, -1 = previous)", to_marker),
    cmd(
        "playlist.quantizeJumps",
        "Quantise song jumps",
        "",
        "",
        "value (none|beat|bar|2bars|4bars: the line a jump waits for while the song plays)",
        |s, p| {
            s.edit().jumps = crate::perform::word(p, "value", "none, beat, bar, 2bars and 4bars")?;
            Ok(json!({"value": s.project.jumps}))
        },
    ),
    cmd("channel.moveUp", "Move channel up", "", "Alt+Up", MANY, |s, p| each(s, p, false, |s, p| nudge_channel(s, p, true))),
    cmd("channel.moveDown", "Move channel down", "", "Alt+Down", MANY, |s, p| each(s, p, true, |s, p| nudge_channel(s, p, false))),
    cmd("channel.sort", "Sort channels", "", "", "by (name: then by mixer track | insert: ties keep their order)", sort_channels),
    cmd("channel.fillSteps", "Fill steps", "", "", "channel?, pattern?, every (steps: 2, 4, 8…), offset? (steps)", fill_steps),
    cmd("channel.routeToFree", "Route to free mixer track", "", "", MANY, |s, p| each(s, p, false, route_to_free)),
    cmd(
        "channel.routeFrom",
        "Route channels starting from mixer track",
        "",
        "",
        "channel?, channels? (indexes; the rack's selection when neither is given), insert (the first channel's mixer track; the next ones take the tracks after it, one each)",
        route_from,
    ),
    cmd("options.project", "Project settings", "", "", "title? (or name), beats_per_bar? (1–32)", project_settings),
    cmd("view.tempoTapper", "Tap tempo", "View/Tap tempo", "Ctrl+Shift+T", "seconds (a clock reading; tap again within two seconds)", tap_tempo),
    cmd("view.undoHistory", "Undo history", "View/Undo history", "", "", |s, _| {
        // The history is a folder of the browser's project tree.
        s.view.browser = true;
        Ok(Value::Null)
    }),
    cmd("edit.history", "Undo history", "", "", "", |s, _| {
        let (undo, redo) = s.history();
        Ok(json!({"undo": undo, "redo": redo}))
    }),
    cmd("channel.selectUnused", "Select unused channels", "Tools/Select unused channels", "", "", select_unused),
    cmd(
        "playlist.stepDraw",
        "Step drawing",
        "",
        "",
        "open? (toggles when omitted): the pencil's drag through an automation clip writes a point on each grid line it crosses",
        |s, p| toggle(s, p, |v| &mut v.arrange.step_draw),
    ),
    cmd(
        "playlist.stretchMode",
        "Stretch mode",
        "",
        "",
        "open? (toggles when omitted): dragging either edge of an audio clip stretches it instead of trimming",
        |s, p| toggle(s, p, |v| &mut v.arrange.stretch_mode),
    ),
];

pub(crate) fn clip_at(s: &Session, p: &Value) -> Result<(usize, Clip)> {
    let i = need(p, "clip")? as usize;
    s.project.clips.get(i).cloned().map(|c| (i, c)).ok_or_else(|| missing("clip", i))
}

fn duplicate_clip(s: &mut Session, p: &Value) -> Result<Value> {
    let (_, clip) = clip_at(s, p)?;
    let start = tick(p, "start").unwrap_or_else(|| clip.end()).min(MAX_TICK);
    let track = index(p, "track", clip.track)?;
    if track >= s.project.tracks.len() {
        return Err(missing("track", track));
    }
    fits_track(&s.project, track, &clip.source)?;
    let clips = &mut s.edit().clips;
    clips.push(Clip { start, track, group: 0, ..clip });
    Ok(json!({"clip": clips.len() - 1}))
}

fn slice_clip(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, clip) = clip_at(s, p)?;
    let at = tick(p, "tick").ok_or_else(|| Error::BadParam("'tick' is required".into()))?;
    if at <= clip.start || at >= clip.end() {
        return Err(Error::BadParam(format!("tick {at} is not inside the clip ({}–{})", clip.start, clip.end())));
    }
    let automation = matches!(clip.source, ClipSource::Automation { .. });
    let made = cut(s, &[i], &[at])?;
    // The part that starts at the cut (a reversed clip cut in its sound can leave a silent one after it).
    let from_cut = made.iter().copied().find(|j| *j != i && s.project.clips.get(*j).is_some_and(|c| c.start == at));
    // It lists every new part too (a reversed clip cut in its sound can make two).
    let mut result = json!({"clip": from_cut.or(made.last().copied()), "clips": made.iter().filter(|j| **j != i).collect::<Vec<_>>()});
    if automation {
        result["splitAfter"] = json!([i]);
    }
    Ok(result)
}

/// Cut the selection at sorted song ticks and return its new indexes. Both halves
/// of an automation clip keep its playback priority. Other tails go at the end.
pub(crate) fn cut(s: &mut Session, list: &[usize], cuts: &[Tick]) -> Result<Vec<usize>> {
    let reversed = split_reversed(s, list.iter().copied(), cuts)?;
    let mut made = Vec::new();
    // What each reversed clip plays of its sample, as the parts need it.
    let sounds: Vec<Option<Sound>> = list.iter().map(|i| s.project.clips.get(*i).map(|c| s.sound(c))).collect();
    // A marker part plays on into its pieces from as far as its sampler has read.
    let session: &Session = s;
    let read: Vec<_> = list
        .iter()
        .filter_map(|&i| Some((i, session.project.clips.get(i)?)))
        .flat_map(|(i, clip)| cuts.iter().filter_map(move |&at| Some((i, at, session.continued_offset(clip, at)?))))
        .collect();
    let project = s.edit();
    let mut selected = Vec::new();
    let mut appended = Vec::new();
    let mut clips = Vec::with_capacity(project.clips.len() + list.len());
    for (i, clip) in project.clips.drain(..).enumerate() {
        let Ok(k) = list.binary_search(&i) else {
            clips.push(clip);
            continue;
        };
        let sound = sounds.get(k).copied().flatten().unwrap_or_else(|| Sound::whole(&clip));
        let start = clips.len();
        let mut from = clip.start;
        let inside = cuts.iter().copied().filter(|at| clip.start < *at && *at < clip.end());
        for to in inside.chain([clip.end()]) {
            for mut part in pieces(&clip, sound, from, to) {
                if let Some(&(.., offset)) = read.iter().find(|(j, at, _)| *j == i && *at == part.start) {
                    resume(&mut part, offset);
                }
                made.extend(fresh(&reversed, i, &part, part.start));
                if part.start == clip.start || matches!(clip.source, ClipSource::Automation { .. }) {
                    clips.push(part);
                } else {
                    appended.push(part);
                }
            }
            from = to;
        }
        selected.extend(start..clips.len());
    }
    selected.extend(clips.len()..clips.len() + appended.len());
    clips.extend(appended);
    project.clips = clips;
    // (Each command that cuts does nothing after it.)
    keep(s, &made)?;
    Ok(selected)
}

/// Has `part` play from `offset`, still on the source it was cut on if it had not been slipped off it.
fn resume(part: &mut Clip, offset: Tick) {
    if let Some(slice) = &mut part.audio.marker_slice
        && slice.cut_offset == Some(part.offset)
    {
        slice.cut_offset = Some(offset);
    }
    part.offset = offset;
}

/// What a reversed audio clip plays of its sample ([`Session::sound`]), as [`pieces`] needs it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sound {
    /// How many ticks from its start the clip plays the sample: it is silent after.
    pub heard: Tick,
    /// Where in the sample (as an offset, in ticks) the clip starts to play it backwards from.
    pub top: f64,
    /// How many ticks of offset the clip plays in a tick of song.
    pub rate: f64,
    /// What keeps it from being cut ([`split_reversed`]), if anything does.
    pub bound: Option<Bound>,
    /// The whole play of a clip that was trimmed, which its parts stay parts of.
    pub untrimmed: Option<Untrimmed>,
}

/// Why no part of a reversed clip could play what the clip plays there: a part starts anew, and
/// plays back from the top of its own length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Bound {
    /// It reaches its sampler's loop and goes round it.
    Loop,
    /// Its sampler's pitch moves as it plays (an envelope or an LFO), and with it how far through
    /// the sample it is.
    Pitch,
}

impl Sound {
    /// A clip that plays all through, from the end of its length back to its offset.
    pub(crate) fn whole(clip: &Clip) -> Self {
        Sound { heard: clip.len, top: f64::from(clip.offset) + f64::from(clip.len), rate: 1.0, bound: None, untrimmed: None }
    }
}

/// The reversed clips of `clips` that a song tick of `cuts` lies inside, each with the song tick
/// its sound ends at. Refuses one that no part of could play what it plays ([`Sound::bound`]).
fn split_reversed(s: &Session, clips: impl IntoIterator<Item = usize>, cuts: &[Tick]) -> Result<Vec<(usize, Tick)>> {
    let mut split = Vec::new();
    for i in clips {
        let Some(clip) = s.project.clips.get(i) else { continue };
        if !clip.audio.reversed || !cuts.iter().any(|at| clip.start < *at && *at < clip.end()) {
            continue;
        }
        let sound = s.sound(clip);
        if let Some(bound) = sound.bound {
            return Err(bound_by(i, bound));
        }
        split.push((i, clip.start.saturating_add(sound.heard.min(clip.len))));
    }
    Ok(split)
}

/// A part an edit left of a reversed clip it split ([`split_reversed`]), which starts its sampler
/// anew: its clip's index, the song tick that clip's sound ended at, and where the part lay in the
/// song before the edit moved it.
struct Part {
    clip: usize,
    heard: Tick,
    was: Tick,
    part: Clip,
}

/// `part` of clip `i`, which the edit has start at song tick `start`, if it is a [`Part`] to check:
/// any part of a clip `split` names, even one that starts where its clip did (the edit can cut
/// the automation there as well, and so change what it starts with).
fn fresh(split: &[(usize, Tick)], i: usize, part: &Clip, start: Tick) -> Option<Part> {
    let &(_, heard) = split.iter().find(|(j, _)| *j == i)?;
    Some(Part { clip: i, heard, was: part.start, part: Clip { start, ..part.clone() } })
}

/// Keeps an edit that split reversed clips only if each of the parts it left plays what its clip
/// played there, in the song as the edit leaves it: it starts its sampler with the automation
/// playing where it now starts, so it is bound as a clip of its own would be, and one that lay in
/// the silence after its clip's sound must stay silent. A command checks once, when all its steps
/// are done, and only the parts it really leaves; a refusal puts back the project
/// ([`Session::execute`]), so a command changes nothing else before it.
fn keep(s: &Session, parts: &[Part]) -> Result<()> {
    let refused = parts.iter().find_map(|Part { clip: i, heard, was, part }| {
        let sound = s.sound(part);
        match sound.bound {
            Some(bound) => Some(bound_by(*i, bound)),
            None if was >= heard && sound.heard > 0 => Some(Error::BadParam(format!(
                "clip {i} plays backwards into silence: cut there, a part could sound where it is silent, with the automation where that part starts (cut the clip after the automation changes, or play it forwards, first)"
            ))),
            None => None,
        }
    });
    refused.map_or(Ok(()), Err)
}

/// Why clip `i` is not cut: `bound` keeps its parts from playing what it plays.
fn bound_by(i: usize, bound: Bound) -> Error {
    let (how, off) = match bound {
        Bound::Loop => ("round its sampler's loop", "the loop"),
        Bound::Pitch => ("while its sampler moves its pitch", "the sampler's pitch envelope and pitch LFO"),
    };
    Error::BadParam(format!("clip {i} plays backwards {how}: cut there, its parts could not play what it plays (turn {off} off, or play it forwards, first)"))
}

/// The parts of a clip that lie in the song from `from` to `to`: one, none, or for a reversed clip
/// two ([`Sound`]). What is cut away is cut from the source as well (the rest plays what it
/// played), and takes the fade at its end with it.
/// A cut inside a fade leaves each side its share: the part that keeps the clip's end keeps the
/// whole fade (too short to finish it, it stops at the level the fade had reached there), and the
/// other part gets what is left of the fade, which so ends when it did.
/// shortcut: that other part fades from (or to) silence, not from the level the fade had reached,
/// so the level steps at the cut; give `AudioProps` a level to fade from if that is heard.
/// A reversed clip plays its sample from `sound.top` back to its offset and can then be silent. A
/// part of it that starts inside that sound and runs on into the silence is two parts, one that
/// plays the rest of the sound and a silent one, so the clip keeps its length: a clip can start
/// its sample backwards from a point or end in silence, not both. The sounding one keeps the
/// clip's fade out, which reaches silence past its end (`AudioProps::fade_out_past`) where the
/// clip's did, so no level changes where the sound ends. (A clip that was trimmed can do both,
/// so its parts stay parts of its whole play: `AudioProps::untrimmed`.)
/// shortcut: of a trimmed clip whose sampler starts late (ENV DELAY), the part before a cut ends as
/// much later, over the part after it; have it stop at the cut if that is heard.
pub(crate) fn pieces(clip: &Clip, sound: Sound, from: Tick, to: Tick) -> Vec<Clip> {
    let heard = clip.start.saturating_add(sound.heard.min(clip.len));
    let (start, end) = (clip.start.max(from), clip.end().min(to));
    if clip.audio.reversed && sound.untrimmed.is_none() && clip.start < start && start < heard && heard < end {
        let past = clip.audio.fade_out_past.saturating_add(clip.end() - heard);
        let fades = |c: Clip| Clip { audio: AudioProps { fade_out: clip.audio.fade_out, fade_out_past: past, ..c.audio }, ..c };
        let sounding = piece(clip, sound, heard, start, heard).map(fades);
        return sounding.into_iter().chain(piece(clip, sound, heard, heard, end)).collect();
    }
    piece(clip, sound, heard, start, end).into_iter().collect()
}

/// The part of `clip` from `start` to `end` (inside it). Reversed, it starts at the clip's start,
/// ends inside the sound (which ends at the song tick `heard`), or lies in the silence after it.
fn piece(clip: &Clip, sound: Sound, heard: Tick, start: Tick, end: Tick) -> Option<Clip> {
    if end <= start {
        return None;
    }
    // All of it is the clip as it is: nothing it plays is worked out again (a rounded `heard`
    // would move a reversed clip's offset).
    if (start, end) == (clip.start, clip.end()) {
        return Some(clip.clone());
    }
    // What a reversed part leaves off at its end is silence: its fade goes on past its end, to
    // reach silence where the clip's did (none, if all of it lay in that silence).
    let silent_after = clip.audio.reversed && end >= heard && end < clip.end();
    let past = clip.audio.fade_out_past.saturating_add(clip.end().saturating_sub(end));
    let (fade_out, fade_out_past) = if silent_after {
        if past < clip.audio.fade_out { (clip.audio.fade_out, past) } else { (0, 0) }
    } else {
        // (A fade that reached silence past the clip's end, cut short, ends at the part's end.)
        let fade_out = match clip.end().saturating_sub(end) {
            0 => clip.audio.fade_out,
            cut => clip.audio.fade_out.saturating_sub(cut.saturating_add(clip.audio.fade_out_past)),
        };
        (fade_out, if end < clip.end() { 0 } else { clip.audio.fade_out_past })
    };
    let sliced = matches!(clip.source, ClipSource::Automation { .. }) && (start != clip.start || end != clip.end());
    let trims = (start - clip.start, clip.end().saturating_sub(end));
    let fades = (clip.audio.fade_in.saturating_sub(trims.0), fade_out);
    let untrimmed = if trims.0 == 0 { clip.audio.untrimmed } else { sound.untrimmed.map(|whole| whole.after(trims.0)) };
    let audio = AudioProps {
        untrimmed,
        automation_trimmed: if sliced { Some(true) } else { clip.audio.automation_trimmed },
        fade_in: fades.0,
        fade_out,
        fade_out_past,
        // A part a marker cut made keeps its warp and fades.
        marker_slice: clip.audio.marker_slice.map(|slice| slice.trimmed(&clip.audio, trims, fades, false)),
        ..clip.audio
    };
    let offset = match untrimmed {
        Some(_) => clip.offset,
        None if clip.audio.reversed => offset_backwards(clip, sound, heard, (start, end)),
        None => clip.offset.saturating_add(trims.0).min(MAX_TICK),
    };
    Some(Clip { start, len: end - start, offset, audio, ..clip.clone() })
}

/// The offset of the part of a reversed, never trimmed `clip` from `start` to `end` ([`piece`]).
fn offset_backwards(clip: &Clip, sound: Sound, heard: Tick, (start, end): (Tick, Tick)) -> Tick {
    let skipped = start - clip.start;
    let offset = if end <= heard {
        // It plays back from where the clip was in its sample at the part's end.
        (sound.top - f64::from(end - clip.start) * sound.rate).round().clamp(0.0, f64::from(MAX_TICK)) as Tick
    } else if skipped == 0 {
        // (A part from the clip's start into the silence plays as the clip did.)
        clip.offset
    } else {
        // In the silence: past the end of what the clip plays (as far past as it was), it stays silent.
        clip.offset.saturating_add(skipped).max(sound.top.ceil().clamp(0.0, f64::from(MAX_TICK)) as Tick)
    };
    offset.min(MAX_TICK)
}

/// Replaces the song from `from` to `to` with `gap` ticks of silence: what lies in the range goes,
/// clips across its edges are cut there, and everything after it (markers too) follows the change
/// in length. With `from` equal to `to` nothing goes: the song opens up at that point. `whole`
/// leaves every clip that starts before `from` as it is, uncut (only for opening up).
/// Returns the original indexes after which a new automation half was inserted, and the parts of
/// reversed clips it split, for the command to [`keep`] when it is done.
fn ripple(s: &mut Session, from: Tick, to: Tick, gap: Tick, whole: bool) -> Result<(Vec<usize>, Vec<Part>)> {
    let across = s.project.clips.iter().enumerate().filter(|(_, c)| !(whole && c.start < from)).map(|(i, _)| i).collect::<Vec<_>>();
    let reversed = split_reversed(s, across, &[from, to])?;
    let mut made = Vec::new();
    let sounds: Vec<Sound> = s.project.clips.iter().map(|clip| s.sound(clip)).collect();
    let project = s.edit();
    // (What is pushed past the end of time stops there.)
    let land = |at: Tick| at.saturating_sub(to).saturating_add(from).saturating_add(gap).min(MAX_TICK);
    let mut tails = Vec::new();
    let mut split = Vec::new();
    for (i, (clip, sound)) in std::mem::take(&mut project.clips).into_iter().zip(sounds).enumerate() {
        if whole && clip.start < from {
            project.clips.push(clip);
            continue;
        }
        // (A reversed clip can leave a sounding and a silent part on either side: [`pieces`].)
        let tail = pieces(&clip, sound, to, Tick::MAX);
        // (What lies in the range goes, and is not checked.)
        made.extend(tail.iter().filter_map(|part| fresh(&reversed, i, part, land(part.start))));
        let mut tail = tail.into_iter().map(|tail| Clip { start: land(tail.start), ..tail }).peekable();
        let head = pieces(&clip, sound, 0, from);
        made.extend(head.iter().filter_map(|part| fresh(&reversed, i, part, part.start)));
        let mut head = head.into_iter();
        if let Some(first) = head.next() {
            project.clips.push(first);
            // As in cut, keep both halves of a curve in playback order.
            if matches!(clip.source, ClipSource::Automation { .. }) && tail.peek().is_some() {
                split.push(i);
                project.clips.extend(head);
                project.clips.extend(tail);
            } else {
                tails.extend(head);
                tails.extend(tail);
            }
        } else {
            project.clips.extend(tail.next());
            tails.extend(tail);
        }
    }
    project.clips.extend(tails);
    project.markers.retain(|m| m.tick < from || m.tick >= to);
    project.markers.iter_mut().filter(|m| m.tick >= to).for_each(|m| m.tick = land(m.tick));
    // A jump goes where what it went to went, and from what is gone to where it was.
    project.markers.iter_mut().filter(|m| m.kind == MarkerKind::Jump && m.to >= from).for_each(|m| m.to = if m.to >= to { land(m.to) } else { from });
    // A change of time signature that the move took off its bar line goes on to the next.
    project.settle_signatures();
    Ok((split, made))
}

/// `start` and `end` when the parameters name a range: both or neither, the end after the start.
pub(crate) fn range(p: &Value) -> Result<Option<(Tick, Tick)>> {
    match (tick(p, "start"), tick(p, "end")) {
        (None, None) if p.get("start").is_none() && p.get("end").is_none() => Ok(None),
        (Some(start), Some(end)) if end > start => Ok(Some((start, end))),
        (Some(start), Some(end)) => Err(Error::BadParam(format!("the range must end after it starts ({start}–{end})"))),
        _ => Err(Error::BadParam("'start' and 'end' (ticks) go together".into())),
    }
}

/// The range a time command works on: the one it is given, else the time selection.
fn time_range(s: &Session, p: &Value) -> Result<(Tick, Tick)> {
    let none = || Error::BadParam("no time is selected: select some (playlist.selectTime) or pass 'start' and 'end' (ticks)".into());
    range(p)?.or(s.view.arrange.time).ok_or_else(none)
}

fn select_time(s: &mut Session, p: &Value) -> Result<Value> {
    s.view.arrange.time = match p.get("marker") {
        None | Some(Value::Null) => range(p)?,
        Some(_) => Some(marker_section(&s.project, index(p, "marker", 0)?)?),
    };
    Ok(json!({"time": s.view.arrange.time}))
}

/// The section a marker starts runs to the next later marker, or to the song end after the last one.
fn marker_section(project: &Project, i: usize) -> Result<(Tick, Tick)> {
    let start = project.markers.get(i).ok_or_else(|| missing("marker", i))?.tick;
    let next = project.markers.iter().map(|m| m.tick).filter(|&tick| tick > start).min();
    let end = next.unwrap_or_else(|| project.song_len());
    if end <= start {
        return Err(Error::BadParam(format!("marker {i} is at or after the end of the song: nothing follows it to select")));
    }
    Ok((start, end))
}

/// Selects the time the given clips span, else the range it is given (the one in sight).
fn select_span(s: &mut Session, p: &Value) -> Result<Value> {
    let span = match clip_span(s, p)? {
        Some(span) => Some(span),
        None => range(p)?,
    };
    // (A span with no length selects nothing, as a selection cannot be empty.)
    let span = span.filter(|(start, end)| end > start);
    s.view.arrange.time = Some(span.ok_or_else(|| Error::BadParam("select clips, or pass 'start' and 'end' (ticks)".into()))?);
    Ok(json!({"time": s.view.arrange.time}))
}

/// Copies the range to the clipboard (`copy`), takes it out of the song (`remove`), or both.
fn take_time(s: &mut Session, p: &Value, copy: bool, remove: bool) -> Result<Value> {
    let (from, to) = time_range(s, p)?;
    let mut copied = None;
    if copy {
        // Only the parts it copies of a reversed clip it cuts are checked, where they lie.
        let reversed = split_reversed(s, 0..s.project.clips.len(), &[from, to])?;
        let mut made = Vec::new();
        let mut parts = Vec::new();
        for (i, clip) in s.project.clips.iter().enumerate() {
            for part in pieces(clip, s.sound(clip), from, to) {
                made.extend(fresh(&reversed, i, &part, part.start));
                parts.push(part);
            }
        }
        // They are checked as the copy plays them: with the automation parts copied with them, not
        // the curves those were cut from. The song itself does not change.
        if !made.is_empty() {
            let song = Arc::clone(&s.project);
            s.edit().clips = parts.clone();
            let kept = keep(s, &made);
            s.project = song;
            kept?;
        }
        let clips = parts.into_iter().map(|part| Clip { start: part.start - from, ..part }).collect();
        copied = Some(Clipboard {
            clips,
            len: to - from,
            from: Some(s.project.clone()),
            paths: s.path.iter().map(|path| song_file(path)).collect(),
            pattern_ids: s.pattern_ids.clone(),
        });
    }
    if remove {
        let (_, made) = ripple(s, from, to, 0, false)?;
        keep(s, &made)?;
        s.view.arrange.time = None;
    }
    // (The clipboard changes only once nothing is refused.)
    if let Some(copied) = copied {
        s.clips = copied;
    }
    Ok(json!({"start": from, "end": to}))
}

/// The open project is being saved to `path`: if it is the song the clips were copied in, that
/// file is their song too.
pub(crate) fn saved(s: &mut Session, path: &str) {
    let same_song = s.clips.pattern_ids.same_project(&s.pattern_ids) || is_song_file(s);
    let path = song_file(path);
    if !same_song {
        // Another song takes the place of that file.
        s.clips.paths.retain(|p| *p != path);
    } else if !s.clips.paths.contains(&path) {
        s.clips.paths.push(path);
    }
}

/// How the clipboard knows file `path`: one file reached by another path is still the same file.
fn song_file(path: &str) -> String {
    crate::workspace::real(std::path::Path::new(path)).to_string_lossy().into_owned()
}

/// Whether the open project's file is one of the song the clips were copied in.
fn is_song_file(s: &Session) -> bool {
    s.path.as_deref().is_some_and(|path| s.clips.paths.contains(&song_file(path)))
}

/// Resolve the clips and check their destinations before opening a gap. A clip whose pattern,
/// audio or automation clip is gone since it was copied is left out, so its track need not be visible.
fn landing(s: &Session, at: Tick, top: Option<usize>, visible: bool) -> Result<Vec<Clip>> {
    let first = s.clips.clips.iter().map(|c| c.track).min().unwrap_or(0);
    let last = s.project.tracks.len().saturating_sub(1);
    let then = s.clips.from.as_ref().unwrap_or(&s.project);
    let mut moved = BTreeMap::<u64, usize>::new();
    // A clipboard outlives the project. Only its original project shares the IDs it was copied with.
    let same_project = s.clips.pattern_ids.same_project(&s.pattern_ids);
    // (Opened again, as by Revert, it has new IDs and is still the same song.)
    let same_song = same_project || is_song_file(s);
    if same_project && !Arc::ptr_eq(&s.clips.pattern_ids, &s.pattern_ids) {
        moved.extend(s.pattern_ids.iter().enumerate().map(|(index, &id)| (id, index)));
    }
    let landed = |c: &Clip| {
        let source = match c.source {
            ClipSource::Pattern { index } if same_project => {
                let id = s.clips.pattern_ids.get(index)?;
                let index = if s.pattern_ids.get(index) == Some(id) { index } else { *moved.get(id)? };
                ClipSource::Pattern { index }
            }
            _ => relocate(then, &s.project, same_song, &c.source)?,
        };
        Some(Clip {
            source,
            start: c.start.saturating_add(at).min(MAX_TICK),
            track: (c.track - first).saturating_add(top.unwrap_or(first)).min(last),
            ..c.clone()
        })
    };
    let copies: Vec<Clip> = s.clips.clips.iter().filter_map(landed).collect();
    if copies.is_empty() && !s.clips.clips.is_empty() {
        return Err(Error::NotFound("what the copied clips played: it is not in this project, so there is nothing to paste".into()));
    }
    for clip in &copies {
        fits_track(&s.project, clip.track, &clip.source)?;
        in_sight_of(s, visible, clip.track)?;
    }
    Ok(copies)
}

fn place(s: &mut Session, copies: Vec<Clip>) -> Vec<usize> {
    let clips = &mut s.edit().clips;
    let from = clips.len();
    clips.extend(copies);
    crate::workspace::fresh_groups(clips, from);
    (from..clips.len()).collect()
}

pub(crate) fn playhead(s: &Session) -> Tick {
    s.with_renderer(|r| r.pos_ticks()).clamp(0.0, f64::from(MAX_TICK)) as Tick
}

/// Opens the song up at `at` by the length that was copied and puts the copy there.
fn paste_time(s: &mut Session, p: &Value) -> Result<Value> {
    let len = s.clips.len;
    if len == 0 {
        return Err(Error::BadParam("nothing is copied: copy some time or some clips first".into()));
    }
    let at = tick(p, "at").or(s.view.arrange.time.map(|time| time.0)).unwrap_or_else(|| playhead(s));
    let copies = landing(s, at, None, in_sight(p)?)?;
    let (_, made) = ripple(s, at, at, len, false)?;
    let clips = place(s, copies);
    // The parts the song opened up are checked with the automation pasted into the gap.
    keep(s, &made)?;
    let end = at.saturating_add(len).min(MAX_TICK);
    s.view.arrange.time = Some((at, end));
    Ok(json!({"start": at, "end": end, "clips": clips}))
}

/// Opens a gap as long as the range at its start; `whole` keeps the clips across it uncut.
fn insert_silence(s: &mut Session, p: &Value, whole: bool) -> Result<Value> {
    let (from, to) = time_range(s, p)?;
    let (split, made) = ripple(s, from, from, to - from, whole)?;
    keep(s, &made)?;
    let mut result = json!({"start": from, "end": to});
    if !split.is_empty() {
        result["splitAfter"] = json!(split);
    }
    Ok(result)
}

/// Every clip that sounds inside the range (with the rest of its group): the playlist selects them.
fn select_clips_in_time(s: &mut Session, p: &Value) -> Result<Value> {
    let (from, to) = time_range(s, p)?;
    let inside = s.project.clips.iter().enumerate().filter(|(_, c)| !c.frozen_original() && c.start < to && c.end() > from).map(|(i, _)| i).collect();
    let clips = crate::workspace::grouped(&s.project, inside, in_sight(p)?);
    Ok(select_clips(s, clips))
}

/// Add a clip to the disjoint spans already covered on its track. Only the nearest span to
/// the left can cross its start. Each span we absorb leaves the map just once.
fn cover(spans: &mut BTreeMap<Tick, Tick>, mut start: Tick, mut end: Tick) -> bool {
    if let Some((&from, &to)) = spans.range(..=start).next_back()
        && to > start
    {
        if to >= end {
            // In a project supplied directly a clip can have zero length. It must be strictly inside.
            return from < end;
        }
        start = from;
    }
    let mut overlaps = false;
    while let Some((&from, &to)) = spans.range(start..end).next() {
        spans.remove(&from);
        end = end.max(to);
        // An earlier zero-length clip at the new start gives way without overlapping.
        overlaps |= to > start;
    }
    spans.insert(start, end);
    overlaps
}

/// Later clips are drawn above earlier clips on their track. Hidden freeze originals occupy no layer.
fn select_excess(s: &mut Session, exact: bool) -> Value {
    let mut stacks = BTreeSet::new();
    let mut tracks = BTreeMap::new();
    let mut selected = Vec::new();
    for (i, clip) in s.project.clips.iter().enumerate().filter(|(_, clip)| !clip.frozen_original()) {
        let above =
            if exact { !stacks.insert((clip.track, clip.start, clip.len)) } else { cover(tracks.entry(clip.track).or_default(), clip.start, clip.end()) };
        if above {
            selected.push(i);
        }
    }
    select_clips(s, selected)
}

fn select_clips(s: &mut Session, clips: Vec<usize>) -> Value {
    s.view.composer.select = Some(clips.clone());
    json!({"clips": clips})
}

fn copy_clips(s: &mut Session, p: &Value, cut: bool) -> Result<Value> {
    let list = if cut { clips_to_remove(s, p)? } else { clip_list(s, p)? };
    let chosen = || list.iter().filter_map(|i| s.project.clips.get(*i));
    let from = chosen().map(|c| c.start).min().unwrap_or(0);
    let len = chosen().map(Clip::end).max().unwrap_or(0).saturating_sub(from);
    let clipboard = Clipboard {
        clips: chosen().map(|c| Clip { start: c.start - from, ..c.clone() }).collect(),
        len,
        from: Some(s.project.clone()),
        paths: s.path.iter().map(|path| song_file(path)).collect(),
        pattern_ids: s.pattern_ids.clone(),
    };
    if cut {
        remove_at(s, &list);
    }
    s.clips = clipboard;
    Ok(json!({"copied": list.len()}))
}

fn paste_clips(s: &mut Session, p: &Value) -> Result<Value> {
    if s.clips.clips.is_empty() {
        return Err(Error::BadParam("no clips are copied: cut or copy some first".into()));
    }
    let top = p.get("track").filter(|track| !track.is_null()).map(|_| track_at(s, p)).transpose()?;
    let copies = landing(s, tick(p, "at").unwrap_or_else(|| playhead(s)), top, in_sight(p)?)?;
    let clips = place(s, copies);
    Ok(json!({"clips": clips}))
}

/// The `track` parameter: a track the playlist has.
pub(crate) fn track_at(s: &Session, p: &Value) -> Result<usize> {
    let i = p.get("track").and_then(Value::as_u64).ok_or_else(|| Error::BadParam("'track' (index) is required".into()))? as usize;
    if i < s.project.tracks.len() { Ok(i) } else { Err(missing("track", i)) }
}

/// The labels of the steps that insert, delete and move playlist tracks.
const INSERT_TRACK: &str = "Insert track";
const DELETE_TRACK: &str = "Delete track";
const MOVE_TRACK: &str = "Move track";

/// Renumbers the tracks the clips are on: `to` says where a track went, `None` that it is gone,
/// and its clips with it. The armed track goes along, and is disarmed when it is gone.
fn retrack(s: &mut Session, to: impl Fn(usize) -> Option<usize>) {
    s.edit().clips.retain_mut(|clip| to(clip.track).map(|track| clip.track = track).is_some());
    s.view.arrange.armed = s.view.arrange.armed.and_then(&to);
    s.track_edits = s.track_edits.wrapping_add(1);
}

fn insert_track(s: &mut Session, p: &Value) -> Result<Value> {
    let count = s.project.tracks.len();
    // One past the last track adds a track at the end.
    let i = index(p, "track", count)?;
    if i > count {
        return Err(missing("track", i));
    }
    if count >= MAX_TRACKS {
        return Err(Error::BadParam(format!("a playlist holds at most {MAX_TRACKS} tracks")));
    }
    let project = s.edit();
    // A track inserted inside a group's run joins it.
    let group = joined(&project.tracks, i.checked_sub(1), Some(i));
    project.tracks.insert(i, Track { group, ..Track::default() });
    retrack(s, |track| Some(if track >= i { track.saturating_add(1) } else { track }));
    Ok(json!({"track": i}))
}

fn delete_track(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track_at(s, p)?;
    if s.project.tracks.len() < 2 {
        return Err(Error::BadParam("the playlist keeps its last track".into()));
    }
    let project = s.edit();
    project.tracks.remove(i);
    // (A group whose last track this was goes with it.)
    settle_groups(&mut project.tracks, &mut project.track_groups);
    retrack(s, |track| if track == i { None } else { Some(if track > i { track - 1 } else { track }) });
    Ok(Value::Null)
}

fn move_track(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track_at(s, p)?;
    let to = p.get("to").and_then(Value::as_u64).ok_or_else(|| Error::BadParam("'to' (track index) is required".into()))? as usize;
    if to >= s.project.tracks.len() {
        return Err(missing("track", to));
    }
    if to != i {
        let project = s.edit();
        let mut track = project.tracks.remove(i);
        // It stays in its group next to another of its tracks, and joins one it lands inside.
        let (above, below) = (to.checked_sub(1), Some(to));
        let next_to = |j: Option<usize>| j.and_then(|j| project.tracks.get(j)).is_some_and(|t| t.group == track.group);
        if !next_to(above) && !next_to(below) {
            track.group = joined(&project.tracks, above, below);
        }
        project.tracks.insert(to, track);
        settle_groups(&mut project.tracks, &mut project.track_groups);
        // The tracks between the two places each step one towards where it came from.
        retrack(s, |track| {
            Some(if track == i {
                to
            } else if (i..=to).contains(&track) {
                track - 1
            } else if (to..=i).contains(&track) {
                track + 1
            } else {
                track
            })
        });
    }
    Ok(json!({"track": to}))
}

/// The group a track put between `above` and `below` lands inside: theirs, when both are in it.
fn joined(tracks: &[Track], above: Option<usize>, below: Option<usize>) -> u32 {
    let group = |j: Option<usize>| j.and_then(|j| tracks.get(j)).map_or(0, |t| t.group);
    if group(above) == group(below) { group(above) } else { 0 }
}

/// The `group` parameter: the id of a group of the playlist's tracks.
fn group_at(s: &Session, p: &Value) -> Result<u32> {
    let id = p.get("group").and_then(Value::as_u64).ok_or_else(|| Error::BadParam("'group' (id) is required".into()))?;
    s.project.track_groups.iter().find(|g| u64::from(g.id) == id).map(|g| g.id).ok_or_else(|| Error::NotFound(format!("track group {id}")))
}

fn group_tracks(s: &mut Session, p: &Value) -> Result<Value> {
    let from = track_at(s, &json!({"track": p.get("from")})).map_err(|_| Error::BadParam("'from' (the first track of the run) is required".into()))?;
    let to = track_at(s, &json!({"track": p.get("to")})).map_err(|_| Error::BadParam("'to' (the last track of the run) is required".into()))?;
    let (mut from, mut to) = (from.min(to), from.max(to));
    let joined = p.get("group").filter(|g| !g.is_null()).map(|_| group_at(s, p)).transpose()?;
    if let Some(id) = joined {
        // The run and the group's tracks become one run, with nothing between them.
        let (first, last) = s.project.tracks.iter().enumerate().filter(|(_, t)| t.group == id).fold((usize::MAX, 0), |(a, b), (i, _)| (a.min(i), b.max(i)));
        if from > last.saturating_add(1) || to.saturating_add(1) < first {
            return Err(Error::BadParam(format!("tracks {from} to {to} are not next to group {id}'s tracks ({first} to {last})")));
        }
        (from, to) = (from.min(first), to.max(last));
    }
    let project = s.edit();
    // The least id no group has: never one already taken, whatever ids a file brought.
    let free = (1..=u32::MAX).find(|id| project.track_groups.iter().all(|g| g.id != *id)).unwrap_or(u32::MAX);
    let id = joined.unwrap_or_else(|| {
        let id = free;
        let name = text(p, "name").map_or_else(|| format!("Group {}", project.track_groups.len() + 1), |n| n.chars().take(64).collect());
        let color = project.tracks.get(from).map_or(Track::default().color, |t| t.color);
        project.track_groups.push(TrackGroup { id, name, color, ..TrackGroup::default() });
        id
    });
    for track in project.tracks.get_mut(from..=to).into_iter().flatten() {
        track.group = id;
    }
    // A group whose run this cut in two keeps the part above.
    settle_groups(&mut project.tracks, &mut project.track_groups);
    Ok(json!({"group": id}))
}

fn ungroup_tracks(s: &mut Session, p: &Value) -> Result<Value> {
    let id = group_at(s, p)?;
    let project = s.edit();
    project.tracks.iter_mut().filter(|t| t.group == id).for_each(|t| t.group = 0);
    project.track_groups.retain(|g| g.id != id);
    Ok(Value::Null)
}

fn track_group(s: &mut Session, p: &Value) -> Result<Value> {
    let id = group_at(s, p)?;
    let group = s.edit().track_groups.iter_mut().find(|g| g.id == id).ok_or_else(|| Error::NotFound(format!("track group {id}")))?;
    crate::commands::set_common(p, &mut group.name, &mut group.color, &mut group.muted)?;
    if let Some(folded) = flag(p, "folded")? {
        group.folded = folded;
    }
    Ok(Value::Null)
}

fn zoom_fit(s: &mut Session, _: &Value) -> Result<Value> {
    s.view.arrange.show = Some((0, s.project.song_len().max(s.project.bar_ticks())));
    Ok(Value::Null)
}

/// Shows the span of the given clips, else the time selection.
fn zoom_selection(s: &mut Session, p: &Value) -> Result<Value> {
    let span = clip_span(s, p)?.or(s.view.arrange.time);
    let (start, end) = span.ok_or_else(|| Error::BadParam("nothing is selected: select clips or some time first".into()))?;
    s.view.arrange.show = Some((start, end.max(start.saturating_add(1))));
    Ok(json!({"start": start, "end": end}))
}

/// From the earliest start to the latest end of the clips `clips` names (and the rest of their
/// groups); `None` when it names none.
fn clip_span(s: &Session, p: &Value) -> Result<Option<(Tick, Tick)>> {
    if p.get("clips").and_then(Value::as_array).is_none_or(|clips| clips.is_empty()) {
        return Ok(None);
    }
    let list = clip_list(s, p)?;
    let chosen = || list.iter().filter_map(|i| s.project.clips.get(*i));
    Ok(chosen().map(|c| c.start).min().zip(chosen().map(Clip::end).max()))
}

/// The `clips` parameter: the clips it names and the rest of their groups, each once, in ascending order.
pub(crate) fn clip_list(s: &Session, p: &Value) -> Result<Vec<usize>> {
    clips_for_edit(s, p, false)
}

pub(crate) fn clips_for_edit(s: &Session, p: &Value, alone: bool) -> Result<Vec<usize>> {
    let visible = in_sight(p)?;
    let clips = named_clips(s, p)?;
    Ok(if alone { clips } else { crate::workspace::grouped(&s.project, clips, visible) })
}

/// The clips `clips` names, in order, without the rest of their groups.
fn named_clips(s: &Session, p: &Value) -> Result<Vec<usize>> {
    let list = p.get("clips").and_then(Value::as_array).filter(|l| !l.is_empty());
    let list = list.ok_or_else(|| Error::BadParam("'clips' (a list of clip indexes, at least one) is required".into()))?;
    let mut clips = list
        .iter()
        .map(|v| {
            let i = crate::commands::whole(v).ok_or_else(|| Error::BadParam(format!("'clips' holds clip indexes, not {v}")))?;
            if i < s.project.clips.len() { Ok(i) } else { Err(missing("clip", i)) }
        })
        .collect::<Result<Vec<_>>>()?;
    clips.sort_unstable();
    clips.dedup();
    Ok(clips)
}

/// `inSight`: the command acts as the playlist shows the tracks. A member of a clip group on a
/// track folded away in its track group is left out unless named itself, and nothing lands on
/// such a track.
pub(crate) fn in_sight(p: &Value) -> Result<bool> {
    Ok(flag(p, "inSight")?.unwrap_or(false))
}

/// Refused, with `inSight`, for a clip landing on a track folded away in its group.
fn in_sight_of(s: &Session, visible: bool, track: usize) -> Result<()> {
    if visible && s.project.group_of(track).is_some_and(|g| g.folded) {
        return Err(Error::BadParam(format!("track {track} is folded away in its group: unfold the group first")));
    }
    Ok(())
}

/// Moves a group of clips in time and across tracks. The group keeps its shape: it stops as a
/// whole at the start and the end of the song and at the first and last track.
fn move_clips(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clip_list(s, p)?;
    let delta = |key: &str| crate::commands::delta(p, key);
    let last = i64::try_from(s.project.tracks.len().saturating_sub(1)).unwrap_or(i64::MAX);
    let track = |c: &Clip| i64::try_from(c.track).unwrap_or(i64::MAX);
    let chosen = || list.iter().filter_map(|i| s.project.clips.get(*i));
    let (first_start, last_start) = (chosen().map(|c| i64::from(c.start)).min().unwrap_or(0), chosen().map(|c| i64::from(c.start)).max().unwrap_or(0));
    let (top, bottom) = (chosen().map(track).min().unwrap_or(0), chosen().map(track).max().unwrap_or(0));
    let dstart = delta("dstart").min(i64::from(MAX_TICK) - last_start).max(-first_start);
    let dtrack = delta("dtrack").min(last.saturating_sub(bottom)).max(-top);
    // Nothing to do is not an edit (a drag held against the edge asks for this every frame).
    if dstart != 0 || dtrack != 0 {
        if dtrack != 0 {
            let visible = in_sight(p)?;
            let began = s.gesture_base("playlist.moveClips", p);
            for (i, clip) in list.iter().filter_map(|i| Some((*i, s.project.clips.get(*i)?))) {
                let to = track(clip).saturating_add(dtrack).clamp(0, last) as usize;
                // A drag may bring a clip back to the track it took it from, locked or not.
                let home = began.and_then(|began| began.clips.get(i)).is_some_and(|from| from.track == to && from.source == clip.source);
                if !home {
                    fits_track(&s.project, to, &clip.source)?;
                }
                in_sight_of(s, visible, to)?;
            }
        }
        let clips = &mut s.edit().clips;
        for (_, clip) in clips.iter_mut().enumerate().filter(|(i, _)| list.binary_search(i).is_ok()) {
            clip.start = i64::from(clip.start).saturating_add(dstart).clamp(0, i64::from(MAX_TICK)) as u32;
            clip.track = track(clip).saturating_add(dtrack).clamp(0, last) as usize;
        }
    }
    Ok(json!({"dstart": dstart, "dtrack": dtrack}))
}

/// Snaps each named clip independently to the nearest Playlist grid line.
fn quantize_clips(s: &mut Session, p: &Value) -> Result<Value> {
    let list = named_clips(s, p)?;
    let bars = s.project.bars();
    let mode = s.view.arrange.snap.unwrap_or(s.view.snap);
    // Line follows the playlist's zoom when it is given, else it is the beats of its usual zoom.
    let zoom = match p.get("zoom") {
        None | Some(Value::Null) => None,
        Some(_) => Some(num(p, "zoom").filter(|z| z.is_finite() && *z > 0.0).ok_or_else(|| Error::BadParam("'zoom' is points a tick, above 0".into()))?),
    };
    let line = |start: Tick| {
        let (before, after) = bars.grid_lines(start, |s| mode.cell(zoom.map_or(s.beat, |z| crate::views::Snap::playlist_line(z as f32, s)), s.beat, s.len));
        // A line past the song's end is out of reach: the one before stays on the grid.
        if start - before < after - start || after > MAX_TICK { before } else { after }
    };
    let moved: Vec<(usize, Tick)> = list
        .iter()
        .filter_map(|i| {
            let start = s.project.clips.get(*i)?.start;
            Some((*i, line(start))).filter(|(_, to)| *to != start)
        })
        .collect();
    // Nothing to do is not an edit.
    if !moved.is_empty() {
        let clips = &mut s.edit().clips;
        for (i, to) in &moved {
            if let Some(clip) = clips.get_mut(*i) {
                clip.start = *to;
            }
        }
    }
    Ok(json!({"quantized": moved.len()}))
}

fn clips_to_remove(s: &Session, p: &Value) -> Result<Vec<usize>> {
    clips_for_edit(s, p, flag(p, "alone")?.unwrap_or(false))
}

fn remove_clips(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clips_to_remove(s, p)?;
    remove_at(s, &list);
    Ok(json!({"removed": list.len()}))
}

fn remove_at(s: &mut Session, list: &[usize]) {
    let mut at = 0;
    s.edit().clips.retain(|_| {
        at += 1;
        list.binary_search(&(at - 1)).is_err()
    });
}

/// Copies a group of clips later by the length of the time selection, else to just after the span
/// the group covers, so repeating it tiles the song.
fn duplicate_clips(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clip_list(s, p)?;
    let chosen: Vec<Clip> = list.iter().filter_map(|i| s.project.clips.get(*i).cloned()).collect();
    let from = chosen.iter().map(|c| c.start).min().unwrap_or(0);
    let span = match s.view.arrange.time {
        Some((start, end)) => end.saturating_sub(start),
        None => chosen.iter().map(Clip::end).max().unwrap_or(0).saturating_sub(from),
    };
    let clips = &mut s.edit().clips;
    let first = clips.len();
    clips.extend(chosen.into_iter().map(|c| Clip { start: c.start.saturating_add(span).min(MAX_TICK), ..c }));
    crate::workspace::fresh_groups(clips, first);
    Ok(json!({"clips": (first..clips.len()).collect::<Vec<_>>()}))
}

/// Mutes or unmutes a group of clips; with no `muted`, unmutes when all are muted, else mutes.
fn mute_clips(s: &mut Session, p: &Value) -> Result<Value> {
    let list = clips_for_edit(s, p, flag(p, "alone")?.unwrap_or(false))?;
    let all = list.iter().all(|i| s.project.clips.get(*i).is_some_and(|c| c.muted));
    let muted = flag(p, "muted")?.unwrap_or(!all);
    let clips = &mut s.edit().clips;
    for (_, clip) in clips.iter_mut().enumerate().filter(|(i, _)| list.binary_search(i).is_ok()) {
        clip.muted = muted;
    }
    Ok(json!({"muted": muted}))
}

/// Gives a pattern clip its own copy of its pattern, an audio clip its own copy of its channel
/// (the same file, its own settings), or an automation clip its own copy of its curve, and selects
/// the pattern or channel copy, so editing it leaves the other clips of that source alone. The
/// clip keeps its place, trim and fades.
fn make_unique(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, clip) = clip_at(s, p)?;
    if clip.audio.frozen != 0 {
        return Err(Error::BadParam("unfreeze the track before making its clip unique".into()));
    }
    let index = match clip.source {
        ClipSource::Audio { channel } => return unique_channel(s, i, clip.track, channel),
        ClipSource::Automation { index } => return unique_curve(s, i, clip.track, index),
        ClipSource::Pattern { index } => index,
    };
    let clone = ALL.iter().find(|c| c.id == "pattern.clone").ok_or_else(|| Error::UnknownCommand("pattern.clone".into()))?;
    let made = (clone.run)(s, &json!({"pattern": index}))?;
    let pattern = made["pattern"].as_u64().ok_or_else(|| Error::NotFound("the cloned pattern".into()))? as usize;
    // The copy is a pattern its track does not hold yet.
    fits_track(&s.project, clip.track, &ClipSource::Pattern { index: pattern })?;
    if let Some(clip) = s.edit().clips.get_mut(i) {
        clip.source = ClipSource::Pattern { index: pattern };
    }
    Ok(json!({"pattern": pattern}))
}

/// Places a copy of a pattern clip at `start` on `track` and makes it unique: the original keeps
/// its pattern, and the copy keeps the clip's trim. One step; a track that does not take the copy
/// (one locked to other content) leaves neither the clip nor the pattern behind.
fn duplicate_unique(s: &mut Session, p: &Value) -> Result<Value> {
    let (i, clip) = clip_at(s, p)?;
    if !matches!(clip.source, ClipSource::Pattern { .. }) {
        return Err(Error::BadParam(format!("clip {i} is not a pattern clip")));
    }
    let start = tick(p, "start").unwrap_or(clip.start).min(MAX_TICK);
    let track = index(p, "track", clip.track)?;
    if track >= s.project.tracks.len() {
        return Err(missing("track", track));
    }
    let clips = &mut s.edit().clips;
    clips.push(Clip { start, track, group: 0, ..clip });
    let copy = clips.len() - 1;
    let made = make_unique(s, &json!({"clip": copy}))?;
    Ok(json!({"clip": copy, "pattern": made["pattern"]}))
}

/// Points automation clip `i` at a copy of curve `index`, added at the end of the automation
/// list under a numbered name, so its points can change without moving the other clips' curve.
fn unique_curve(s: &mut Session, i: usize, track: usize, index: usize) -> Result<Value> {
    let curve = s.project.automation.get(index).ok_or_else(|| missing("automation clip", index))?;
    let made = s.project.automation.len();
    let mut number = made + 1;
    let name = loop {
        let name = format!("{} #{number}", curve.name);
        if !s.project.automation.iter().any(|other| other.name == name) {
            break name;
        }
        number += 1;
    };
    let copy = AutomationClip { name, favorite: false, ..curve.clone() };
    let source = ClipSource::Automation { index: made };
    fits_track(&s.project, track, &source)?;
    let project = s.edit();
    project.automation.push(copy);
    if let Some(clip) = project.clips.get_mut(i) {
        clip.source = source;
    }
    Ok(json!({"automation": made}))
}

/// Points audio clip `i` at a copy of channel `id`, placed after it in the rack. Unlike
/// `channel.clone` the copy takes none of the channel's notes: it plays only this clip.
fn unique_channel(s: &mut Session, i: usize, track: usize, id: u32) -> Result<Value> {
    let was = channel_ids(s);
    let at = was.iter().position(|c| *c == id).ok_or_else(|| Error::NotFound(format!("channel {id} of clip {i}")))?;
    let project = s.edit();
    let copy = project.channels.get(at).cloned().ok_or_else(|| missing("channel", at))?;
    let new = project.add_channel(copy).ok_or_else(rack_full)?;
    let ch = project.channels.remove(new);
    let new_id = ch.id;
    project.channels.insert(at + 1, ch);
    project.follow_channels(&was);
    let source = ClipSource::Audio { channel: new_id };
    fits_track(project, track, &source)?;
    if let Some(clip) = project.clips.get_mut(i) {
        clip.source = source;
    }
    s.channel = at + 1;
    Ok(json!({"channel": at + 1}))
}

/// Mutes every track but this one, which sounds even in a muted group; when that is already so,
/// unmutes them all and ends the solo. Group mutes are left as they are: one comes back with the
/// solo's end.
fn solo_track(s: &mut Session, p: &Value) -> Result<Value> {
    let i = track_at(s, p)?;
    let solo = !s.project.tracks.iter().enumerate().all(|(j, t)| t.muted == (j != i) && t.soloed == (j == i));
    for (j, track) in s.edit().tracks.iter_mut().enumerate() {
        track.muted = solo && j != i;
        track.soloed = solo && j == i;
    }
    Ok(json!({"solo": solo}))
}

fn set_loop(s: &mut Session, p: &Value) -> Result<Value> {
    let (start, end) = range(p)?.ok_or_else(|| Error::BadParam("'start' and 'end' (ticks) are required".into()))?;
    s.loop_range = Some((start, end));
    Ok(json!({"start": start, "end": end}))
}

fn clear_loop(s: &mut Session, _: &Value) -> Result<Value> {
    s.loop_range = None;
    Ok(Value::Null)
}

fn shift(s: &mut Session, p: &Value, insert: bool) -> Result<Value> {
    let from = tick(p, "tick").ok_or_else(|| Error::BadParam("'tick' is required".into()))?;
    let len = tick(p, "len").filter(|l| *l > 0).ok_or_else(|| Error::BadParam("'len' (ticks, more than 0) is required".into()))?;
    let (to, gap) = if insert { (from, len) } else { (from.saturating_add(len), 0) };
    let (_, made) = ripple(s, from, to, gap, false)?;
    keep(s, &made)?;
    Ok(Value::Null)
}

/// What a marker is asked to be: nothing when the command does not say.
fn marker_kind(p: &Value) -> Result<Option<MarkerKind>> {
    let named = |kind: &Value| serde_json::from_value(kind.clone()).map_err(|_| Error::BadParam(format!("kind {kind} is none a marker has: see marker.add")));
    p.get("kind").map(named).transpose()
}

/// Puts `marker` in its place among the others and answers with where it lies. A signature marker
/// takes the signature `p` names (else the one it had, else the one in force there), goes to the
/// nearest bar line and replaces one already on it; the signature markers after it keep their tick
/// while that is still a bar line and else move on to the next ([`Project::settle_signatures`]).
/// One put at the start of the song is the project's own signature, and no marker; one that is the
/// arrangement's own opening metre already (`opening`) stays its marker.
fn place_marker(project: &mut Project, mut marker: Marker, p: &Value, opening: bool) -> Result<Option<usize>> {
    let signature = marker.kind == MarkerKind::Signature;
    (marker.numerator, marker.denominator) = if signature {
        let bars = project.bars();
        let there = *bars.at(marker.tick);
        let kept = Some((marker.numerator, marker.denominator)).filter(|kept| kept.0 > 0).unwrap_or((there.beats, there.unit));
        let (beats, unit) = crate::views::signature(p, kept)?;
        if !(1..=32).contains(&beats) {
            return Err(Error::BadParam(format!("a bar has 1 to 32 beats, not {beats}")));
        }
        marker.tick = bars.round(marker.tick);
        marker.name = format!("{beats}/{unit}");
        project.markers.retain(|m| m.kind != MarkerKind::Signature || m.tick != marker.tick);
        (beats, unit)
    } else {
        (0, 0)
    };
    if marker.kind != MarkerKind::Jump {
        marker.to = 0;
    }
    let at = marker.tick;
    if signature && at == 0 && !opening {
        (project.beats_per_bar, project.beat_unit) = (marker.numerator, marker.denominator);
        // Every arrangement counts its bars from the project's own signature.
        project.settle_every_signature();
    } else {
        project.markers.push(marker);
        project.markers.sort_by_key(|m| m.tick);
        project.settle_signatures();
    }
    // The sorts are stable, so the marker pushed last is the last of its sort on its tick (a
    // signature marker may have settled onto it since).
    Ok(project.markers.iter().rposition(|m| m.tick == at && (m.kind == MarkerKind::Signature) == signature))
}

fn marker_add(s: &mut Session, p: &Value) -> Result<Value> {
    let at = tick(p, "tick").unwrap_or_else(|| playhead(s));
    let kind = marker_kind(p)?.unwrap_or_default();
    let project = s.edit();
    let name = text(p, "name").map_or_else(|| format!("Marker {}", project.markers.len() + 1), |n| n.chars().take(64).collect());
    // What is typed for a signature marker is its signature ("7/8"), as in marker.set.
    let typed = p.get("name").filter(|_| kind == MarkerKind::Signature);
    let signature = json!({"numerator": p.get("numerator"), "denominator": p.get("denominator"), "name": typed});
    let to = tick(p, "to").unwrap_or(0);
    Ok(json!({"marker": place_marker(project, Marker { tick: at, name, kind, to, ..Marker::default() }, &signature, false)?}))
}

/// A plain marker at each end of the range, in one step to undo.
fn mark_time(s: &mut Session, p: &Value) -> Result<Value> {
    for key in ["start", "end"] {
        if let Some(n) = num(p, key)
            && (n.fract() != 0.0 || !(0.0..=f64::from(MAX_TICK)).contains(&n))
        {
            return Err(Error::BadParam(format!("'{key}' must be a whole tick from 0 to {MAX_TICK}")));
        }
    }
    let (start, end) = time_range(s, p)?;
    if end <= start {
        return Err(Error::BadParam("the time selection must end after it starts".into()));
    }
    marker_add(s, &json!({"tick": start}))?;
    marker_add(s, &json!({"tick": end}))?;
    Ok(json!({"start": start, "end": end}))
}

fn marker_signature(s: &mut Session, p: &Value) -> Result<Value> {
    let at = match num(p, "bar") {
        Some(bar) => s.project.bars().bar_tick((bar.clamp(1.0, f64::from(MAX_TICK)) as u32) - 1).min(MAX_TICK),
        None => tick(p, "tick").unwrap_or_else(|| playhead(s)),
    };
    let project = s.edit();
    let marker = place_marker(project, Marker { tick: at, kind: MarkerKind::Signature, ..Marker::default() }, p, false)?;
    let (bars, tick) = (project.bars(), marker.and_then(|i| project.markers.get(i)).map_or(0, |m| m.tick));
    let there = bars.at(tick);
    Ok(json!({"marker": marker, "tick": tick, "bar": there.bar_of(tick) + 1, "numerator": there.beats, "denominator": there.unit}))
}

/// Applies the requested metre to the range and restores the preceding metre at its end.
/// The changes of signature inside the range go; those after it keep their tick while that is still a bar line. From the start of the
/// song it is this arrangement's opening metre: the patterns and the other arrangements keep theirs.
fn signature_time(s: &mut Session, p: &Value) -> Result<Value> {
    // Never the signature in force: a range without one to put in would only lose its changes.
    if text(p, "name").is_none() {
        need(p, "numerator")?;
    }
    // The shared parser would put the current denominator, or a truncated number, for a bad one.
    for field in ["numerator", "denominator"] {
        if p.get(field).is_some_and(|v| v.as_f64().is_none_or(|n| n < 0.0 || n.fract() != 0.0)) {
            return Err(Error::BadParam(format!("'{field}' is a whole number")));
        }
    }
    let (from, to) = time_range(s, p)?;
    let bars = s.project.bars();
    let start = bars.round(from);
    let current = bars.at(start);
    let (beats, unit) = crate::views::signature(p, (current.beats, current.unit))?;
    let before = *bars.at(start.saturating_sub(1));
    if !(1..=32).contains(&beats) {
        return Err(Error::BadParam(format!("a bar has 1 to 32 beats, not {beats}")));
    }
    // The bar line of the new signature nearest the selection's end, at least a bar on.
    let len = PPQ * 4 / unit * beats;
    let end = start.saturating_add((to.saturating_sub(start).saturating_add(len / 2) / len).max(1).saturating_mul(len));
    if end > MAX_TICK {
        return Err(Error::BadParam("the selected bars reach beyond the timeline limit".into()));
    }
    let signature = |m: &Marker| m.kind == MarkerKind::Signature;
    // Rounding either boundary and settling the later bars must preserve changes outside the selection.
    let meter = |m: &Marker| (m.tick, m.numerator, m.denominator);
    let kept: Vec<_> = s.project.markers.iter().filter(|m| signature(m) && !(from..to).contains(&m.tick)).map(meter).collect();
    let project = s.edit();
    project.markers.retain(|m| !signature(m) || m.tick < start || m.tick >= end);
    // A change of signature at the end is in force after the range already.
    let ended = project.markers.iter().any(|m| signature(m) && m.tick == end);
    if start > 0 || (beats, unit) != (project.beats_per_bar, project.beat_unit) {
        project.markers.push(Marker::signature(start, beats, unit));
    }
    if !ended && (beats, unit) != (before.beats, before.unit) {
        project.markers.push(Marker::signature(end, before.beats, before.unit));
    }
    let marker_count = project.markers.len();
    project.settle_signatures();
    if project.markers.len() < marker_count {
        return Err(Error::BadParam("the selected signature would merge later signature changes onto one bar line".into()));
    }
    let mut settled = project.markers.iter().filter(|m| signature(m)).map(meter);
    if let Some(lost) = kept.into_iter().find(|k| !settled.any(|m| m == *k)) {
        return Err(Error::BadParam(format!("the selected bars would change the signature marker at tick {}", lost.0)));
    }
    Ok(json!({"start": start, "end": end, "numerator": beats, "denominator": unit}))
}

/// The jumps that follow the marker a `marker.set` drag holds, kept for the whole drag: once it
/// shares a tick with another marker, the tick alone no longer tells which one a jump goes to.
#[derive(Clone, Debug)]
pub(crate) struct MarkerDrag {
    drag: String,
    /// Where the held marker lies now: an update of the drag that edits another starts afresh.
    held: usize,
    /// Places among the markers that are not signatures, the held one aside: no move reorders them.
    others: Vec<usize>,
    /// The held marker jumps to itself.
    itself: bool,
}

/// The markers that are not signatures, but the one at `held`.
fn unheld(markers: &mut [Marker], held: usize) -> impl Iterator<Item = &mut Marker> {
    markers.iter_mut().enumerate().filter(move |(k, m)| *k != held && m.kind != MarkerKind::Signature).map(|(_, m)| m)
}

fn marker_set(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "marker")? as usize;
    let kind = marker_kind(p)?;
    let drag = text(p, "drag").map(str::to_string);
    // The gesture's own record, not its undo step: that ends when the drag comes back to where it began.
    let going = s.marker_drag.take().filter(|d| Some(&d.drag) == drag.as_ref() && d.held == i);
    let project = s.edit();
    let Some(was) = project.markers.get(i).map(|m| m.tick) else {
        return Err(missing("marker", i));
    };
    let to = tick(p, "to");
    // The jumps to where it was follow it, unless another marker is still there to jump to.
    let mut follow = going.unwrap_or_else(|| {
        let free = !unheld(&mut project.markers, i).any(|m| m.tick == was);
        let aimed = |m: &Marker| free && m.kind == MarkerKind::Jump && m.to == was;
        let others = unheld(&mut project.markers, i).enumerate().filter(|(_, m)| aimed(m)).map(|(k, _)| k).collect();
        MarkerDrag { drag: drag.clone().unwrap_or_default(), held: i, others, itself: project.markers.get(i).is_some_and(aimed) }
    });
    // A target given is the one it keeps.
    follow.itself &= to.is_none();
    // Taken out and put back: the bar line a signature marker goes to is one of the song without it.
    let mut marker = project.markers.remove(i);
    // The arrangement's own opening metre stays its own; a signature moved to the start is the project's.
    let opening = marker.kind == MarkerKind::Signature && marker.tick == 0;
    marker.kind = kind.unwrap_or(marker.kind);
    if let Some(name) = text(p, "name").filter(|_| marker.kind != MarkerKind::Signature) {
        marker.name = name.chars().take(64).collect();
    }
    marker.tick = tick(p, "tick").unwrap_or(marker.tick);
    if opening && marker.kind == MarkerKind::Signature && marker.tick != 0 {
        return Err(Error::BadParam("the arrangement's opening signature stays at tick 0".into()));
    }
    marker.to = to.unwrap_or(marker.to);
    // What is typed for a signature marker is its signature ("7/8").
    let typed = p.get("name").filter(|_| marker.kind == MarkerKind::Signature);
    let signature = json!({"numerator": p.get("numerator"), "denominator": p.get("denominator"), "name": typed});
    let placed = place_marker(project, marker, &signature, opening)?;
    if let Some((at, now)) = placed.and_then(|at| project.markers.get(at).map(|m| (at, m.tick))) {
        for (k, m) in unheld(&mut project.markers, at).enumerate() {
            if follow.others.contains(&k) && m.kind == MarkerKind::Jump {
                m.to = now;
            }
        }
        if let Some(m) = project.markers.get_mut(at).filter(|m| follow.itself && m.kind == MarkerKind::Jump) {
            m.to = now;
        }
    }
    s.marker_drag = drag.and(placed).map(|held| MarkerDrag { held, ..follow });
    Ok(json!({"marker": placed}))
}

fn marker_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "marker")? as usize;
    let project = s.edit();
    if i >= project.markers.len() {
        return Err(missing("marker", i));
    }
    project.markers.remove(i);
    project.settle_signatures();
    Ok(Value::Null)
}

fn to_marker(s: &mut Session, p: &Value) -> Result<Value> {
    let forward = need(p, "delta")? >= 0.0;
    let pos = s.with_renderer(|r| r.pos_ticks());
    let ticks = s.project.markers.iter().map(|m| f64::from(m.tick));
    let target = if forward { ticks.filter(|t| *t > pos + 0.5).reduce(f64::min) } else { ticks.filter(|t| *t < pos - 0.5).reduce(f64::max) };
    let Some(target) = target else { return Err(Error::NotFound(format!("no marker {} the playhead", if forward { "after" } else { "before" }))) };
    // A jump to a marker sets the song position as a click on it does (`transport.seek`).
    s.live.start = target;
    s.with_renderer(|r| r.jump(target));
    Ok(json!({"tick": target}))
}

fn nudge_channel(s: &mut Session, p: &Value, up: bool) -> Result<Value> {
    let i = index(p, "channel", s.channel)?;
    let len = s.project.channels.len();
    let to = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < len) };
    let Some(to) = to.filter(|_| i < len) else { return Err(Error::BadParam("the channel is already at that end of the rack".into())) };
    let was = crate::commands::channel_ids(s);
    let project = s.edit();
    project.channels.swap(i, to);
    project.follow_channels(&was);
    s.channel = to;
    Ok(json!({"channel": to}))
}

/// Reorders the whole rack; every channel keeps its notes, instrument and mixer track, and the
/// focused channel stays focused.
fn sort_channels(s: &mut Session, p: &Value) -> Result<Value> {
    let by_name = match text(p, "by") {
        Some("name") => true,
        Some("insert") => false,
        _ => return Err(Error::BadParam("by is name or insert".into())),
    };
    let was = channel_ids(s);
    let focused = was.get(s.channel).copied();
    let project = s.edit();
    // Stable, so channels that tie keep the order they had.
    if by_name {
        project.channels.sort_by_cached_key(|c| (c.name.to_lowercase(), c.insert));
    } else {
        project.channels.sort_by_key(|c| c.insert);
    }
    project.follow_channels(&was);
    s.channel = focused.and_then(|id| s.project.channels.iter().position(|c| c.id == id)).unwrap_or(s.channel);
    Ok(json!({"channel": s.channel}))
}

/// Replaces the channel's steps in the first bar with one every `every` steps.
fn fill_steps(s: &mut Session, p: &Value) -> Result<Value> {
    let every = need(p, "every")?.clamp(1.0, 64.0) as u32;
    let offset = num(p, "offset").unwrap_or(0.0).clamp(0.0, 63.0) as u32;
    let steps = s.project.bar_ticks() / loopcraft_project::STEP;
    let notes = notes_mut(s, p)?;
    // Only steps are replaced: longer notes stay, as Clear and Paste steps keep them.
    notes.retain(|n| n.start >= steps * loopcraft_project::STEP || !crate::steps::is_step(n));
    notes.extend((offset..steps).step_by(every as usize).map(|step| loopcraft_project::Note { start: step * loopcraft_project::STEP, ..Default::default() }));
    Ok(json!({"steps": (offset..steps).step_by(every as usize).count()}))
}

/// Sends the channel to the first mixer track nothing else feeds (no channel, send, Playlist track,
/// metronome or live input) and names the track after it.
fn route_to_free(s: &mut Session, p: &Value) -> Result<Value> {
    let i = index(p, "channel", s.channel)?;
    let mut used = crate::routing::fed_from_outside(s);
    let project = s.edit();
    used.extend(project.channels.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, c)| c.insert));
    used.extend(project.mixer.iter().flat_map(|track| &track.sends).map(|send| send.to));
    let free = (1..project.mixer.len()).find(|m| !used.contains(m)).ok_or_else(|| Error::BadParam("every mixer track is in use".into()))?;
    let channel = project.channels.get_mut(i).ok_or_else(|| missing("channel", i))?;
    channel.insert = free;
    let (name, color) = (channel.name.clone(), channel.color);
    if let Some(track) = project.mixer.get_mut(free) {
        track.name = name;
        track.color = color;
    }
    s.insert = free;
    Ok(json!({"insert": free}))
}

/// Routes the channels, in rack order, to `insert`, `insert + 1` and on: refused as a whole when
/// the run would start on the master or pass the last mixer track.
fn route_from(s: &mut Session, p: &Value) -> Result<Value> {
    let list = targets(s, p)?;
    let start = need_index(p, "insert")?;
    let tracks = s.project.mixer.len();
    if let Some(gone) = list.iter().find(|i| **i >= s.project.channels.len()) {
        return Err(missing("channel", *gone));
    }
    if start == 0 || start.saturating_add(list.len()) > tracks {
        return Err(Error::BadParam(format!("{} channels from mixer track {start} need tracks 1 to {}", list.len(), tracks.saturating_sub(1))));
    }
    let channels = &mut s.edit().channels;
    for (k, i) in list.iter().enumerate() {
        if let Some(ch) = channels.get_mut(*i) {
            ch.insert = start + k;
        }
    }
    Ok(json!({"channels": list.len(), "insert": start}))
}

fn project_settings(s: &mut Session, p: &Value) -> Result<Value> {
    let project = s.edit();
    // `name` is what the menu's prompt hands over.
    if let Some(title) = text(p, "title").or_else(|| text(p, "name")) {
        project.title = title.chars().take(120).collect();
    }
    if let Some(beats) = num(p, "beats_per_bar") {
        project.beats_per_bar = beats.clamp(1.0, 32.0) as u32;
        project.settle_every_signature();
    }
    Ok(json!({"title": project.title, "beats_per_bar": project.beats_per_bar}))
}

/// One tap. From the second tap of a run on, the tempo follows the average gap between taps.
fn tap_tempo(s: &mut Session, p: &Value) -> Result<Value> {
    let now = need(p, "seconds")?;
    if s.taps.last().is_some_and(|last| now - last > 2.0 || now < *last) {
        s.taps.clear();
    }
    s.taps.push(now);
    // The last eight taps: enough to steady the hand, few enough to follow a change.
    let keep = s.taps.len().saturating_sub(8);
    s.taps.drain(..keep);
    let (Some(first), Some(last)) = (s.taps.first(), s.taps.last()) else { return Ok(Value::Null) };
    if s.taps.len() < 2 || last <= first {
        return Ok(json!({"taps": s.taps.len()}));
    }
    let bpm = (60.0 * (s.taps.len() - 1) as f64 / (last - first)).clamp(10.0, 522.0);
    s.edit().tempo = (bpm * 10.0).round() as f32 / 10.0;
    Ok(json!({"taps": s.taps.len(), "bpm": s.project.tempo}))
}

/// Channels with no notes in any pattern, their own or those of a channel they are layered under,
/// and no audio clip: selects the first and lists them all.
fn select_unused(s: &mut Session, _: &Value) -> Result<Value> {
    let project = &s.project;
    let played = crate::chansettings::played(project);
    let unused: Vec<usize> = project
        .channels
        .iter()
        .enumerate()
        .filter(|(_, ch)| {
            let audio = project.all_clips().any(|c| c.source == ClipSource::Audio { channel: ch.id });
            !played.contains(&ch.id) && !audio
        })
        .map(|(i, _)| i)
        .collect();
    // They become the rack's selection, so the next delete takes them all.
    let ids = unused.iter().filter_map(|i| project.channels.get(*i).map(|c| c.id)).collect();
    if let Some(first) = unused.first() {
        (s.channel, s.view.rack.selected) = (*first, ids);
    }
    Ok(json!({"channels": unused}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(s: &mut Session, id: &str, p: Value) -> Value {
        s.execute(id, &p).unwrap_or_else(|e| panic!("{id} {p}: {e}"))
    }

    #[test]
    fn step_drawing_toggles_or_is_set() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "playlist.stepDraw", json!({})), json!({"open": true}));
        assert_eq!(s.inspect()["view"]["arrange"]["step_draw"], json!(true));
        assert_eq!(run(&mut s, "playlist.stepDraw", json!({"open": true})), json!({"open": true}));
        assert_eq!(run(&mut s, "playlist.stepDraw", json!({})), json!({"open": false}));
        assert!(!s.view.arrange.step_draw);
    }

    #[test]
    fn excess_clip_commands_report_the_upper_layers_on_each_track() {
        let mut s = Session::default();
        for (track, start) in [(0, 0), (0, 0), (1, 0), (1, 192), (2, 0), (2, 384)] {
            run(&mut s, "playlist.addClip", json!({"track": track, "start": start, "len": 384}));
        }
        for (id, expected) in [("playlist.selectOverlapping", vec![1, 3]), ("playlist.selectStacked", vec![1])] {
            assert_eq!(run(&mut s, id, json!({}))["clips"], json!(expected));
            assert_eq!(s.view.composer.select.take(), Some(expected));
        }
    }

    #[test]
    fn a_clip_bridging_earlier_clips_covers_the_gaps_for_later_layers() {
        let mut s = Session::default();
        // The rightmost clip was drawn first. The fourth reaches across both gaps.
        for (start, len) in [(600, 120), (0, 120), (240, 120), (48, 600), (360, 24), (720, 24), (48, 24), (48, 600)] {
            run(&mut s, "playlist.addClip", json!({"track": 0, "start": start, "len": len}));
        }
        assert_eq!(run(&mut s, "playlist.selectOverlapping", json!({}))["clips"], json!([3, 4, 6, 7]));
        assert_eq!(run(&mut s, "playlist.selectStacked", json!({}))["clips"], json!([7]));
    }

    #[test]
    fn an_empty_clip_overlaps_only_strictly_inside_another_in_either_order() {
        let mut s = Session::default();
        // Loading a file clamps lengths. An in-memory project can have empty clips.
        for (start, len) in [(48, 0), (48, 24), (48, 0), (60, 0), (72, 0), (72, 24), (120, 0), (108, 24)] {
            run(&mut s, "playlist.addClip", json!({"start": start}));
            if let Some(clip) = s.edit().clips.last_mut() {
                clip.len = len;
            }
        }
        assert_eq!(run(&mut s, "playlist.selectOverlapping", json!({}))["clips"], json!([3, 7]));
        assert_eq!(run(&mut s, "playlist.selectStacked", json!({}))["clips"], json!([2]));
    }

    #[test]
    fn headless_editor_snap_commands_set_and_clear_independent_overrides() {
        let mut s = Session::default();
        for (command, snap, piano, playlist) in [
            ("piano.snap", Some("step"), Some("step"), None),
            ("playlist.snap", Some("none"), Some("step"), Some("none")),
            ("piano.snap", None, None, Some("none")),
            ("playlist.snap", None, None, None),
        ] {
            let args = json!({"command": command, "params": {"snap": snap}});
            s.control("engine.execute", &args).unwrap().unwrap();
            let state = s.control("engine.inspect", &json!({})).unwrap().unwrap();
            assert_eq!(state["view"]["piano"]["snap"], json!(piano));
            assert_eq!(state["view"]["arrange"]["snap"], json!(playlist));
        }
        for bad in [json!({}), json!({"snap": "unknown"}), json!({"snap": 0})] {
            assert!(s.execute("piano.snap", &bad).is_err());
        }
    }

    #[test]
    fn a_clip_sliced_inside_a_note_plays_the_rest_of_it_only_when_asked() {
        use loopcraft_audio::{PlayMode, render_span, ticks_to_secs};
        use loopcraft_project::PPQ;
        let dir = std::env::temp_dir().join(format!("loopcraft-cut-notes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        // A held note two beats long, under a clip sliced after its first beat.
        run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        let beat = (ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let sum = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
        let render = |s: &Session, start, end| render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((start, end)), 0.0).0;
        let energy = |s: &Session| {
            let out = render(s, 0, 3 * PPQ);
            let x = &out.channels[0];
            (sum(&x[..beat]), sum(&x[beat..2 * beat]), sum(&x[15 * beat / 8..2 * beat]), sum(&x[11 * beat / 4..3 * beat]))
        };
        // Both pieces: the note rings on through the slice, played once either way.
        let whole = energy(&s);
        assert!(whole.0 > 1.0 && whole.1 > 1.0, "{whole:?}");
        assert_eq!(run(&mut s, "options.playCutNotes", json!({}))["on"], true);
        assert_eq!(energy(&s), whole, "a sliced clip does not start its note again");
        let range = render(&s, PPQ, 2 * PPQ);
        assert!(sum(&range.channels[0][7 * beat / 8..beat]) > 1.0, "export starting at the slice sustains the note");
        let midway = render(&s, PPQ / 2, 2 * PPQ);
        assert!(sum(&midway.channels[0][..beat / 2]) < 1e-6 && sum(&midway.channels[0][beat..]) > 1.0, "the first piece missed the onset");

        // The clip is audible at the boundary, but was muted when its note was due.
        run(&mut s, "playlist.muteClips", json!({"clips": [0], "muted": true}));
        let mut live = loopcraft_audio::Renderer::new(s.project.clone(), s.bank(), 8000.0);
        live.mode = PlayMode::Song;
        live.play();
        let mut before = vec![0.0; 2 * (beat / 2)];
        live.render(&mut before);
        assert!(sum(&before) < 1e-6);
        run(&mut s, "playlist.muteClips", json!({"clips": [0], "muted": false}));
        live.set_project(s.project.clone());
        let mut after = vec![0.0; 3 * beat];
        live.render(&mut after);
        assert!(sum(&after[..beat - 2]) < 1e-6 && sum(&after[11 * beat / 4..]) > 1.0, "unmuting after the onset lets the next slice resume it");

        // The second piece alone sounds its beat with the option on, from where it starts.
        run(&mut s, "playlist.removeClip", json!({"clip": 0}));
        let rest = energy(&s);
        assert!(rest.0 < 1e-6 && rest.2 > 1.0 && rest.3 < 1e-6, "{rest:?}");
        assert_eq!(run(&mut s, "options.playCutNotes", json!({"on": false}))["on"], false);
        assert!(energy(&s).1 < 1e-6, "off, the piece is silent");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.checked("options.playCutNotes"), Some(true), "the choice is an undo step");

        // Saved and opened again, the choice stays.
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        assert_eq!(opened.checked("options.playCutNotes"), Some(true));
        assert_eq!(energy(&opened), rest);
        std::fs::remove_dir_all(dir).unwrap();

        run(&mut s, "channel.settings", json!({"channel": ch, "gate": 0.25}));
        assert!(energy(&s).1 < 1e-6, "the shortened note ended before the cut");
        run(&mut s, "channel.settings", json!({"channel": ch, "gate": 1.5}));
        let extended = render(&s, PPQ, 4 * PPQ);
        let x = &extended.channels[0];
        assert!(sum(&x[15 * beat / 8..2 * beat]) > 1.0 && sum(&x[11 * beat / 4..]) < 1e-6, "the scaled note has two beats left");
    }

    #[test]
    fn slicing_a_playing_clip_keeps_the_original_voice() {
        use loopcraft_audio::{PlayMode, Renderer, ticks_to_secs};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "key": 60, "start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        let beat = (ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let start = |s: &Session| {
            let mut r = Renderer::new(s.project.clone(), s.bank(), 8000.0);
            r.mode = PlayMode::Song;
            r.play();
            r.render(&mut vec![0.0; 2 * (beat / 2)]);
            r
        };
        let (mut whole, mut sliced, mut reordered, mut deleted, mut trimmed, mut moved) = (start(&s), start(&s), start(&s), start(&s), start(&s), start(&s));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        sliced.set_project(s.project.clone());
        deleted.set_project(s.project.clone());
        // Moving the track renumbers both pieces while the note sounds.
        run(&mut s, "playlist.moveTrack", json!({"track": 0, "to": 1}));
        assert!(s.project.clips.iter().all(|c| c.track == 1));
        moved.set_project(s.project.clone());
        run(&mut s, "playlist.moveTrack", json!({"track": 1, "to": 0}));
        s.edit().clips.reverse();
        reordered.set_project(s.project.clone());
        // Deleting the left piece, or trimming the left edge to the cut, leaves only the right one.
        run(&mut s, "playlist.removeClip", json!({"clip": 1}));
        deleted.set_project(s.project.clone());
        trimmed.set_project(s.project.clone());
        let (mut expected, mut actual) = (vec![0.0; 3 * beat], vec![0.0; 3 * beat]);
        whole.render(&mut expected);
        sliced.render(&mut actual);
        assert!(expected[2 * beat..].iter().any(|v| v.abs() > 0.01));
        assert!(actual == expected, "inserting the cut after the onset preserves every sample");
        reordered.render(&mut actual);
        assert!(actual == expected, "the slice follows the placement when its index changes");
        deleted.render(&mut actual);
        assert!(actual == expected, "deleting the left piece before the cut keeps the voice");
        trimmed.render(&mut actual);
        assert!(actual == expected, "trimming the left edge keeps the voice");
        moved.render(&mut actual);
        assert!(actual == expected, "moving the track keeps the voice");

        // A fresh render of the surviving piece alone still plays the remaining beat.
        let rest = loopcraft_audio::render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((PPQ, 2 * PPQ)), 0.0).0;
        assert!(rest.channels[0][7 * beat / 8..beat].iter().any(|v| v.abs() > 0.01));

        // A copy stacked over a placement that plays on past its start sounds a note of its own.
        let mut copy = s.project.clips[0].clone();
        let clip = &mut s.edit().clips[0];
        (clip.start, clip.offset, clip.len) = (0, 0, 2 * PPQ);
        let (mut alone, mut stacked) = (start(&s), start(&s));
        (copy.start, copy.offset) = (3 * PPQ / 2, 3 * PPQ / 2);
        s.edit().clips.push(copy);
        stacked.set_project(s.project.clone());
        let (mut once, mut twice) = (vec![0.0; 3 * beat], vec![0.0; 3 * beat]);
        alone.render(&mut once);
        stacked.render(&mut twice);
        assert!(twice != once, "the stacked copy starts its own voice");
    }

    #[test]
    fn a_sliced_copy_on_another_track_starts_its_own_note() {
        use loopcraft_audio::{PlayMode, render_span};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "key": 60, "start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        let render = |s: &Session| render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((0, 2 * PPQ)), 0.0).0.channels;
        let single = render(&s);
        // An aligned copy on the next track, sliced at the first beat, with only its left piece muted.
        let mut copy = s.project.clips[0].clone();
        copy.track = 1;
        s.edit().clips.push(copy);
        run(&mut s, "playlist.sliceClip", json!({"clip": 1, "tick": PPQ}));
        run(&mut s, "playlist.muteClips", json!({"clips": [1], "muted": true}));
        let muted_left = render(&s);

        // Unmuted after its missed onset, before the cut: the first clip is still on its track,
        // so its voice stays with it and the right piece starts its own, as if never unmuted.
        let beat = (loopcraft_audio::ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let start = |s: &Session| {
            let mut r = loopcraft_audio::Renderer::new(s.project.clone(), s.bank(), 8000.0);
            r.mode = PlayMode::Song;
            r.play();
            r.render(&mut vec![0.0; 2 * (beat / 2)]);
            r
        };
        let (mut kept, mut unmuted) = (start(&s), start(&s));
        run(&mut s, "playlist.muteClips", json!({"clips": [1], "muted": false}));
        unmuted.set_project(s.project.clone());
        run(&mut s, "playlist.muteClips", json!({"clips": [1], "muted": true}));
        let (mut expected, mut actual) = (vec![0.0; 3 * beat], vec![0.0; 3 * beat]);
        kept.render(&mut expected);
        unmuted.render(&mut actual);
        assert!(actual == expected, "unmuting the left piece does not hand it the other track's voice");

        run(&mut s, "playlist.removeClip", json!({"clip": 1}));
        assert!(muted_left == render(&s), "a muted left piece is no left piece: the right one starts the rest of the note");
        assert!(muted_left != single, "the first track's voice is not taken over");
    }

    #[test]
    fn a_muted_copy_stacked_over_a_sliced_clip_keeps_the_held_voice() {
        use loopcraft_audio::{PlayMode, Renderer, ticks_to_secs};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "key": 60, "start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        let beat = (ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let start = |s: &Session| {
            let mut r = Renderer::new(s.project.clone(), s.bank(), 8000.0);
            r.mode = PlayMode::Song;
            r.play();
            r.render(&mut vec![0.0; 2 * (beat / 2)]);
            r
        };
        let mut plain = start(&s);
        // A muted, unsliced copy over it on the same track.
        let mut copy = s.project.clips[0].clone();
        copy.muted = true;
        s.edit().clips.push(copy);
        let mut masked = start(&s);
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        masked.set_project(s.project.clone());
        run(&mut s, "playlist.removeClip", json!({"clip": 1}));
        assert!(s.project.clips.iter().all(|c| !c.muted) && s.project.clips.len() == 2);
        plain.set_project(s.project.clone());
        let (mut expected, mut actual) = (vec![0.0; 3 * beat], vec![0.0; 3 * beat]);
        plain.render(&mut expected);
        masked.render(&mut actual);
        assert!(expected[2 * beat..].iter().any(|v| v.abs() > 0.01));
        assert!(actual == expected, "the muted copy does not restart the note at the cut");
    }

    #[test]
    fn moving_a_track_past_a_muted_copy_keeps_the_held_voice() {
        use loopcraft_audio::{PlayMode, Renderer, ticks_to_secs};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "key": 60, "start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        // A muted, aligned copy on the next track; the original sliced after its first beat.
        let mut copy = s.project.clips[0].clone();
        (copy.track, copy.muted) = (1, true);
        s.edit().clips.push(copy);
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        let beat = (ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let start = |s: &Session| {
            let mut r = Renderer::new(s.project.clone(), s.bank(), 8000.0);
            r.mode = PlayMode::Song;
            r.play();
            r.render(&mut vec![0.0; 2 * (beat / 2)]);
            r
        };
        let (mut stays, mut moved) = (start(&s), start(&s));
        // The original's track moves below the copy's, which takes its old index.
        run(&mut s, "playlist.moveTrack", json!({"track": 0, "to": 1}));
        assert!(s.project.clips.iter().all(|c| c.track == usize::from(!c.muted)));
        moved.set_project(s.project.clone());
        let (mut expected, mut actual) = (vec![0.0; 3 * beat], vec![0.0; 3 * beat]);
        stays.render(&mut expected);
        moved.render(&mut actual);
        assert!(expected[2 * beat..].iter().any(|v| v.abs() > 0.01));
        assert!(actual == expected, "the moved original carries its voice through the cut");
    }

    #[test]
    fn dense_layered_clip_notes_use_preallocated_continuations() {
        use loopcraft_audio::{PlayMode, Renderer};
        use loopcraft_project::{Note, PPQ};
        let mut s = Session::default();
        let mut synth = || run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
        let (parent, child) = (synth(), synth());
        run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        let id = s.project.channels[parent].id;
        // Three hundred notes on two instruments all extend past the clip's end.
        s.edit().patterns[0].notes.insert(id, vec![Note { start: PPQ, len: 2 * PPQ, key: 60, ..Note::default() }; 300]);
        for on in [false, true] {
            run(&mut s, "options.playCutNotes", json!({"on": on}));
            let mut r = Renderer::new(s.project.clone(), s.bank(), 8000.0);
            r.mode = PlayMode::Song;
            r.play();
            let mut block = [0.0; 256];
            r.render(&mut block);
            let warm = r.load.allocations;
            r.seek(f64::from(PPQ));
            r.render(&mut block);
            assert!(block.iter().any(|v| v.abs() > 0.01));
            assert_eq!(r.load.allocations, warm, "cut notes enabled = {on}");
        }
    }

    #[test]
    fn adjacent_slices_in_one_block_carry_the_scheduled_note_in_time_order() {
        use loopcraft_audio::{PlayMode, render_span};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": 60, "len": PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": PPQ}));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 4}));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 2}));
        s.edit().clips.reverse();
        let render = |s: &Session| render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((0, PPQ)), 0.0).0;
        for mono in [false, true] {
            run(&mut s, "channel.settings", json!({"channel": ch, "mono": mono, "porta": 40}));
            run(&mut s, "options.playCutNotes", json!({"on": false}));
            let once = render(&s);
            assert!(once.peak() > 0.01);
            run(&mut s, "options.playCutNotes", json!({"on": true}));
            assert!(render(&s).channels == once.channels, "only one onset through both cuts");
        }
    }

    #[test]
    fn a_layer_left_no_room_by_its_parents_arpeggio_starts_nothing_at_a_cut() {
        use loopcraft_audio::{PlayMode, render_span};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let mut synth = || run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
        let (parent, child) = (synth(), synth());
        // The parent is heard on the left, the child on the right.
        s.edit().channels[parent].pan = -1.0;
        s.edit().channels[child].pan = 1.0;
        run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
        run(&mut s, "channel.settings", json!({"channel": parent, "arp": "up", "arp_rate": "1 step"}));
        run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 12}));
        run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 64, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        let render = |s: &Session| render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((0, 2 * PPQ)), 0.0).0.channels;
        // The child's chord while its first key is held: both keys, with room or without.
        let first = |s: &Session| render(s)[1][..200].iter().map(|v| v * v).sum::<f32>();
        let roomy = first(&s);
        // The parent's arpeggio and its echoes take every event the first key becomes.
        run(&mut s, "channel.settings", json!({"channel": parent, "echoes": 16}));
        let full = first(&s);
        assert!(roomy > 0.01 && full > roomy * 0.9, "the child still plays the first key: {full} against {roomy}");
        let whole = render(&s);
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 6}));
        assert!(render(&s) == whole, "the cut starts nothing the unsliced chord does not play");
    }

    #[test]
    fn sliced_layers_end_at_each_instruments_note_off() {
        use loopcraft_audio::{PlayMode, render_span, ticks_to_secs};
        use loopcraft_project::PPQ;
        let mut s = Session::default();
        let mut synth = || run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].as_u64().unwrap() as usize;
        let (parent, child) = (synth(), synth());
        s.edit().channels[parent].pan = -1.0;
        s.edit().channels[child].pan = 1.0;
        run(&mut s, "channel.layer", json!({"channel": parent, "children": [child]}));
        run(&mut s, "note.add", json!({"channel": parent, "start": 0, "key": 60, "len": 2 * PPQ}));
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
        run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
        run(&mut s, "playlist.removeClip", json!({"clip": 0}));
        run(&mut s, "options.playCutNotes", json!({"on": true}));
        let beat = (ticks_to_secs(&s.project, PPQ) * 8000.0) as usize;
        let energy = |x: &[f32]| x.iter().map(|v| v * v).sum::<f32>();
        for scale in [0.25, 1.5] {
            run(&mut s, "channel.settings", json!({"channel": parent, "gate": scale}));
            let out = render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((PPQ, 4 * PPQ)), 0.0).0;
            let (left, right) = (&out.channels[0], &out.channels[1]);
            assert!(energy(&right[7 * beat / 8..beat]) > 1.0 && energy(&right[7 * beat / 4..]) < 1e-6, "the child has one beat left");
            if scale == 0.25 {
                assert!(energy(left) < 1e-6, "the parent ended before the cut");
            } else {
                assert!(energy(&left[15 * beat / 8..2 * beat]) > 1.0 && energy(&left[11 * beat / 4..]) < 1e-6, "the parent has two beats left");
            }
        }
    }

    #[test]
    fn sliced_arpeggio_uses_only_the_keys_still_held() {
        use loopcraft_audio::{PlayMode, render_span};
        use loopcraft_project::PPQ;
        let render = |keys: &[(u8, u32)]| {
            let mut s = Session::default();
            let ch = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
            run(&mut s, "channel.settings", json!({"channel": ch, "arp": "up", "arp_rate": 4}));
            for &(key, len) in keys {
                run(&mut s, "note.add", json!({"channel": ch, "start": 0, "key": key, "len": len}));
            }
            run(&mut s, "playlist.addClip", json!({"start": 0, "len": 2 * PPQ}));
            run(&mut s, "options.playCutNotes", json!({"on": true}));
            run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": PPQ}));
            run(&mut s, "playlist.removeClip", json!({"clip": 0}));
            render_span(s.project.clone(), s.bank(), 8000, PlayMode::Song, Some((PPQ, 2 * PPQ)), 0.0).0.channels
        };
        let held = (64, 2 * PPQ);
        let expected = render(&[held]);
        assert!(expected[0].iter().any(|v| v.abs() > 0.01));
        for chord in [[(60, PPQ), held], [held, (67, PPQ)]] {
            assert!(render(&chord) == expected, "only the surviving key plays for {chord:?}");
        }
    }

    #[test]
    fn clips_duplicate_slice_and_shift() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"start": 384, "len": 768}));
        assert_eq!(run(&mut s, "playlist.duplicateClip", json!({"clip": 0}))["clip"], 1);
        assert_eq!(s.project.clips[1].start, 1152);
        assert_eq!(run(&mut s, "playlist.sliceClip", json!({"clip": 0, "tick": 576}))["clip"], 2);
        let spans: Vec<_> = s.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect();
        assert_eq!(spans, [(384, 192, 0), (1152, 768, 0), (576, 576, 192)]);
        for bad in [json!({"clip": 0, "tick": 384}), json!({"clip": 0, "tick": 9999}), json!({"clip": 9, "tick": 400}), json!({"clip": 0})] {
            assert!(s.execute("playlist.sliceClip", &bad).is_err(), "{bad}");
        }
        run(&mut s, "marker.add", json!({"tick": 1152, "name": "Drop"}));
        run(&mut s, "playlist.insertSpace", json!({"tick": 576, "len": 384}));
        assert_eq!(s.project.clips.iter().map(|c| c.start).collect::<Vec<_>>(), [384, 1536, 960]);
        assert_eq!(s.project.markers[0].tick, 1536);
        // The clip from 960 to 1536 lies across the end of what goes: what is left of it closes up.
        run(&mut s, "playlist.deleteSpace", json!({"tick": 900, "len": 200}));
        assert_eq!(s.project.clips.iter().map(|c| (c.start, c.len, c.offset)).collect::<Vec<_>>(), [(384, 192, 0), (1336, 768, 0), (900, 436, 332)]);
        assert!(s.execute("playlist.insertSpace", &json!({"tick": 0, "len": 0})).is_err());
    }

    #[test]
    fn inserting_and_deleting_space_cut_the_clips_across_its_edges() {
        let mut s = song();
        let before = s.project.clone();
        // The song opens up at 192: the pattern clip over it leaves a part on each side.
        run(&mut s, "playlist.insertSpace", json!({"tick": 192, "len": 384}));
        // Automation halves stay together. The pattern's right half is appended.
        let opened = [(0, 0, 192, 0), (1, 768, 384, 10), (2, 96, 96, 5), (2, 576, 96, 101), (3, 624, 96, 0), (3, 1152, 384, 0), (0, 576, 576, 192)];
        assert_eq!((shapes(&s), marks(&s)), (opened.to_vec(), vec![684, 1344]));
        run(&mut s, "edit.undo", json!({}));
        // 192–576 goes, as `playlist.deleteTime` takes it: the audio clip keeps what lay after it.
        run(&mut s, "playlist.deleteSpace", json!({"tick": 192, "len": 384}));
        assert_eq!(shapes(&s), [(0, 0, 192, 0), (1, 192, 192, 202), (2, 96, 96, 5), (3, 384, 384, 0), (0, 192, 192, 576)]);
        assert_eq!((fades(&s, 1), marks(&s)), ((0, 48), vec![576]));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step each");
    }

    #[test]
    fn inserting_time_moves_later_clips_and_keeps_a_clip_across_it_whole() {
        const BAR: u32 = 384;
        let mut s = Session::default();
        // A sustained four-bar clip, and a fill on another track from bar 3 on.
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "len": 4 * BAR}));
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 2 * BAR, "len": BAR}));
        run(&mut s, "marker.add", json!({"tick": 3 * BAR, "name": "Drop"}));
        let before = s.project.clone();
        let at = json!({"start": 2 * BAR, "end": 3 * BAR});
        assert_eq!(run(&mut s, "playlist.insertTime", at.clone()), json!({"start": 2 * BAR, "end": 3 * BAR}));
        let spans: Vec<_> = s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect();
        assert_eq!(spans, [(0, 0, 4 * BAR, 0), (1, 3 * BAR, BAR, 0)], "the sustained clip is untouched, the fill a bar later");
        assert_eq!(s.project.markers[0].tick, 4 * BAR);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");
        // Inserting silence cuts the sustained clip there instead.
        run(&mut s, "playlist.insertSilence", at);
        let spans: Vec<_> = s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect();
        assert_eq!(spans, [(0, 0, 2 * BAR, 0), (1, 3 * BAR, BAR, 0), (0, 3 * BAR, 2 * BAR, 2 * BAR)]);
        assert!(Session::default().execute("playlist.insertTime", &json!({})).is_err(), "no time selected");
    }

    #[test]
    fn a_marker_selects_its_section_through_the_next_marker_or_the_song_end() {
        const BAR: u32 = 384;
        let mut s = Session::default();
        // A song to the end of bar 8 with markers at bars 3 and 7.
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "len": 8 * BAR}));
        run(&mut s, "marker.add", json!({"tick": 2 * BAR, "name": "Verse"}));
        run(&mut s, "marker.add", json!({"tick": 6 * BAR, "name": "Outro"}));
        let at = |s: &Session, tick: u32| s.project.markers.iter().position(|m| m.tick == tick).unwrap_or_default();
        let verse = at(&s, 2 * BAR);
        let before = s.project.clone();
        assert_eq!(run(&mut s, "playlist.selectTime", json!({"marker": verse}))["time"], json!([2 * BAR, 6 * BAR]), "bars 3–7");
        // Four bars of silence open at bar 3, in one undo step.
        run(&mut s, "playlist.insertSilence", json!({}));
        assert_eq!(s.project.markers.iter().map(|m| m.tick).collect::<Vec<_>>(), [6 * BAR, 10 * BAR]);
        assert_eq!(s.project.clips.iter().map(|c| (c.start, c.len)).collect::<Vec<_>>(), [(0, 2 * BAR), (6 * BAR, 6 * BAR)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");
        run(&mut s, "marker.signature", json!({"bar": 5, "numerator": 4, "denominator": 4}));
        assert_eq!(run(&mut s, "playlist.selectTime", json!({"marker": verse}))["time"], json!([2 * BAR, 4 * BAR]), "bars 3–5");
        let outro = at(&s, 6 * BAR);
        assert_eq!(run(&mut s, "playlist.selectTime", json!({"marker": outro}))["time"], json!([6 * BAR, 8 * BAR]), "the last: bars 7–9");
        for bad in [json!({"marker": 3}), json!({"marker": -1}), json!({"marker": "x"})] {
            assert!(s.execute("playlist.selectTime", &bad).is_err(), "{bad}");
        }
        // A marker at or past the song end has nothing after it to select.
        run(&mut s, "marker.add", json!({"tick": 12 * BAR}));
        assert!(s.execute("playlist.selectTime", &json!({"marker": at(&s, 12 * BAR)})).is_err());
        assert_eq!(s.view.arrange.time, Some((6 * BAR, 8 * BAR)), "a failed selection keeps the one there was");
    }

    fn spans(s: &Session) -> Vec<(usize, u32)> {
        s.project.clips.iter().map(|c| (c.track, c.start)).collect()
    }

    #[test]
    fn the_cursor_stops_with_clips_held_at_the_end_of_the_song() {
        let mut s = Session::default();
        for start in [0, 384] {
            run(&mut s, "playlist.addClip", json!({"track": 0, "start": start, "pattern": 0}));
        }
        let moved = run(&mut s, "playlist.cursorLater", json!({"tick": 0, "track": 0, "clips": [0, 1], "step": MAX_TICK}));
        assert_eq!(moved["cursor"], json!([MAX_TICK - 384, 0]));
        assert_eq!(spans(&s), [(0, MAX_TICK - 384), (0, MAX_TICK)]);
    }

    #[test]
    fn clip_groups_move_duplicate_mute_and_go() {
        let mut s = Session::default();
        for (track, start) in [(0, 0), (1, 384), (2, 768)] {
            run(&mut s, "playlist.addClip", json!({"track": track, "start": start}));
        }
        let moved = run(&mut s, "playlist.moveClips", json!({"clips": [1, 0, 1], "dstart": 96, "dtrack": 2}));
        assert_eq!((moved["dstart"].as_i64(), moved["dtrack"].as_i64()), (Some(96), Some(2)));
        assert_eq!(spans(&s), [(2, 96), (3, 480), (2, 768)]);
        // The group stops as a whole at the song start and the first track, keeping its shape.
        let moved = run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dstart": -5000, "dtrack": -9}));
        assert_eq!((moved["dstart"].as_i64(), moved["dtrack"].as_i64()), (Some(-96), Some(-2)));
        assert_eq!(spans(&s), [(0, 0), (1, 384), (2, 768)]);
        // And at the end of the song, reporting how far it went.
        let moved = run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dstart": MAX_TICK}));
        assert_eq!(moved["dstart"].as_i64(), Some(i64::from(MAX_TICK) - 384));
        assert_eq!(spans(&s), [(0, MAX_TICK - 384), (1, MAX_TICK), (2, 768)]);
        run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dstart": -1e12}));
        let last = s.project.tracks.len() - 1;
        run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dtrack": 1e12}));
        assert_eq!(spans(&s), [(last - 1, 0), (last, 384), (2, 768)]);
        run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dtrack": -1e12}));
        // A drag brings a clip back to the locked track it left, which takes nothing else, and leaves no undo step.
        run(&mut s, "playlist.track", json!({"track": 0, "locked": true}));
        let steps = s.undo.len();
        let drag = |dtrack: i32, key: &str| json!({"clips": [0], "dtrack": dtrack, "drag": key});
        run(&mut s, "playlist.moveClips", drag(3, "a"));
        assert!(s.execute("playlist.moveClips", &drag(-3, "b")).is_err(), "another drag began elsewhere");
        run(&mut s, "playlist.moveClips", drag(-3, "a"));
        assert_eq!((spans(&s)[0].0, s.undo.len()), (0, steps));
        run(&mut s, "playlist.track", json!({"track": 0, "locked": false}));
        // A move that goes nowhere is not an undo step.
        let revision = s.revision;
        run(&mut s, "playlist.moveClips", json!({"clips": [0, 1], "dstart": -1, "dtrack": -1}));
        assert_eq!(s.revision, revision);

        // The copies follow the group's span (0 to 768) and are reported.
        assert_eq!(run(&mut s, "playlist.duplicateClips", json!({"clips": [0, 1]}))["clips"], json!([3, 4]));
        assert_eq!(spans(&s)[3..], [(0, 768), (1, 1152)]);

        // A time selection spaces the copies by its length, wherever it lies: a one-bar clip at
        // bar 3 with four bars selected repeats at bars 7 and 11.
        let bar = 4 * loopcraft_project::PPQ;
        let at = s.project.clips.len();
        let fill = Clip { start: 2 * bar, len: bar, group: 0, ..s.project.clips[0].clone() };
        s.edit().clips.push(fill);
        run(&mut s, "playlist.selectTime", json!({"start": 20 * bar, "end": 24 * bar}));
        let first = run(&mut s, "playlist.duplicateClips", json!({"clips": [at]}))["clips"][0].as_u64().unwrap_or_default();
        run(&mut s, "playlist.duplicateClips", json!({"clips": [first]}));
        let starts = |s: &Session| s.project.clips[at..].iter().map(|c| c.start).collect::<Vec<_>>();
        assert_eq!(starts(&s), [2 * bar, 6 * bar, 10 * bar]);
        // With the selection cleared the copies follow the clip's own span again.
        run(&mut s, "playlist.selectTime", json!({}));
        run(&mut s, "playlist.duplicateClips", json!({"clips": [at]}));
        assert_eq!(starts(&s), [2 * bar, 6 * bar, 10 * bar, 3 * bar]);
        s.edit().clips.truncate(at);

        assert_eq!(run(&mut s, "playlist.muteClips", json!({"clips": [0, 3]}))["muted"], true);
        assert_eq!(run(&mut s, "playlist.muteClips", json!({"clips": [0, 1]}))["muted"], true, "a mixed group mutes");
        assert_eq!(s.project.clips.iter().map(|c| c.muted).collect::<Vec<_>>(), [true, true, false, true, false]);
        assert_eq!(run(&mut s, "playlist.muteClips", json!({"clips": [0, 1, 3]}))["muted"], false);
        run(&mut s, "playlist.muteClips", json!({"clips": [4], "muted": true}));
        assert!(s.project.clips[4].muted && !s.project.clips[0].muted);

        assert_eq!(run(&mut s, "playlist.removeClips", json!({"clips": [4, 0, 0]}))["removed"], 2);
        assert_eq!(spans(&s), [(1, 384), (2, 768), (0, 768)]);

        let before = s.project.clone();
        for command in ["playlist.moveClips", "playlist.removeClips", "playlist.duplicateClips", "playlist.muteClips"] {
            for bad in [json!({}), json!({"clips": []}), json!({"clips": [0, 3]}), json!({"clips": [-1]}), json!({"clips": ["a"]}), json!({"clips": 0})] {
                assert!(s.execute(command, &bad).is_err(), "{command} {bad}");
            }
        }
        assert_eq!(s.project, before, "a refused command changes nothing");
    }

    #[test]
    fn quantize_starts_each_selected_clip_on_the_nearest_snap_line() {
        use crate::views::Snap;
        let mut s = Session::default();
        for (track, start) in [(0, 22), (1, 50), (2, 70)] {
            run(&mut s, "playlist.addClip", json!({"track": track, "start": start, "len": 96}));
        }
        s.edit().clips[1].offset = 12;
        run(&mut s, "playlist.snap", json!({"snap": "step"}));
        let before = s.project.clone();
        let shape = |s: &Session| s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect::<Vec<_>>();
        // Early and late each go their own way; the unselected clip stays off the grid.
        assert_eq!(run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1]}))["quantized"], 2);
        assert_eq!(shape(&s), [(0, 24, 96, 0), (1, 48, 96, 12), (2, 70, 96, 0)]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");

        // Clips already on the grid are not an edit.
        run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1]}));
        let revision = s.revision;
        assert_eq!(run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1]}))["quantized"], 0);
        assert_eq!(s.revision, revision);

        // The playlist follows the toolbar's snap when it has none of its own: beats, then bars.
        run(&mut s, "playlist.snap", json!({"snap": null}));
        s.view.snap = Snap::Bar;
        run(&mut s, "playlist.quantizeClips", json!({"clips": [2]}));
        assert_eq!(s.project.clips[2].start, 0);
        s.edit().clips[2].start = 300;
        s.view.snap = Snap::Auto;
        run(&mut s, "playlist.quantizeClips", json!({"clips": [2]}));
        assert_eq!(s.project.clips[2].start, 288);
        s.view.snap = Snap::None;
        assert_eq!(run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1, 2]}))["quantized"], 0);

        // In 3/4 from bar 2 (tick 384) the bar lines are 288 apart: 650 is nearer 672 than 384.
        s.view.snap = Snap::Bar;
        run(&mut s, "marker.signature", json!({"bar": 2, "numerator": 3}));
        s.edit().clips[2].start = 650;
        run(&mut s, "playlist.quantizeClips", json!({"clips": [2]}));
        assert_eq!(s.project.clips[2].start, 672);

        for bad in [json!({}), json!({"clips": []}), json!({"clips": [9]}), json!({"clips": ["a"]})] {
            assert!(s.execute("playlist.quantizeClips", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn quantize_on_line_follows_the_playlist_zoom_in_each_signature() {
        let mut s = Session::default();
        for start in [24, 17, 29, 500] {
            run(&mut s, "playlist.addClip", json!({"start": start}));
        }
        let starts = |s: &Session| s.project.clips.iter().map(|c| c.start).collect::<Vec<_>>();
        // At a point a tick Line is half steps: a clip on one stays, the others take the nearest.
        run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1, 2], "zoom": 1.0}));
        assert_eq!(starts(&s), [24, 12, 24, 500]);
        // At the usual zoom it is beats, as without a zoom.
        run(&mut s, "playlist.quantizeClips", json!({"clips": [1], "zoom": 0.165}));
        assert_eq!(starts(&s), [24, 0, 24, 500]);
        // Zoomed far out, runs of two bars: in 3/4 from bar 2 (tick 384) those are 576 ticks, and
        // the 4/4 run before it ends there.
        run(&mut s, "marker.signature", json!({"bar": 2, "numerator": 3}));
        s.edit().clips[0].start = 1100;
        run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 3], "zoom": 0.015}));
        assert_eq!(starts(&s), [960, 0, 24, 384]);
        for bad in [json!(0), json!(-1.0), json!("a")] {
            assert!(s.execute("playlist.quantizeClips", &json!({"clips": [0], "zoom": bad})).is_err(), "{bad}");
        }
    }

    #[test]
    fn quantize_steps_continue_across_short_bars() {
        let mut s = Session::default();
        run(&mut s, "pattern.timeSignature", json!({"numerator": 3, "denominator": 32}));
        s.view.snap = crate::views::Snap::Step;
        for start in [48, 44] {
            run(&mut s, "playlist.addClip", json!({"start": start}));
        }
        assert_eq!(run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 1]}))["quantized"], 1);
        assert_eq!((s.project.clips[0].start, s.project.clips[1].start), (48, 48));

        // A new signature at tick 36 ends the preceding cell early and starts a new Step grid.
        run(&mut s, "marker.signature", json!({"bar": 2, "numerator": 4, "denominator": 4}));
        run(&mut s, "playlist.addClip", json!({"start": 33}));
        run(&mut s, "playlist.quantizeClips", json!({"clips": [0, 2]}));
        assert_eq!((s.project.clips[0].start, s.project.clips[2].start), (60, 36));

        // Near the song's end a bar line past it is out of reach: the clip takes the one before.
        run(&mut s, "marker.signature", json!({"bar": 2, "numerator": 3, "denominator": 32}));
        s.view.snap = crate::views::Snap::Bar;
        s.edit().clips[0].start = MAX_TICK - 1;
        run(&mut s, "playlist.quantizeClips", json!({"clips": [0]}));
        assert_eq!(s.project.clips[0].start, MAX_TICK - MAX_TICK % 36);
    }

    /// A song with a clip across each edge of 192–576, one across both, one inside and one after:
    /// (track, start, len, offset) of pattern, audio (with fades), automation, pattern, pattern.
    fn song() -> Session {
        let mut s = Session::default();
        let clip = |track, start, len, offset, source| Clip { track, start, len, offset, source, muted: false, group: 0, audio: AudioProps::default() };
        let audio = AudioProps { fade_in: 48, fade_out: 48, ..AudioProps::default() };
        let project = s.edit();
        project.clips = vec![
            clip(0, 0, 768, 0, ClipSource::Pattern { index: 0 }),
            Clip { audio, ..clip(1, 384, 384, 10, ClipSource::Audio { channel: 1 }) },
            clip(2, 96, 192, 5, ClipSource::Automation { index: 0 }),
            clip(3, 240, 96, 0, ClipSource::Pattern { index: 0 }),
            clip(3, 768, 384, 0, ClipSource::Pattern { index: 0 }),
        ];
        project.markers = vec![Marker { tick: 300, name: "In".into(), ..Marker::default() }, Marker { tick: 960, name: "After".into(), ..Marker::default() }];
        s
    }

    fn shapes(s: &Session) -> Vec<(usize, u32, u32, u32)> {
        s.project.clips.iter().map(|c| (c.track, c.start, c.len, c.offset)).collect()
    }

    fn fades(s: &Session, clip: usize) -> (u32, u32) {
        (s.project.clips[clip].audio.fade_in, s.project.clips[clip].audio.fade_out)
    }

    fn marks(s: &Session) -> Vec<u32> {
        s.project.markers.iter().map(|m| m.tick).collect()
    }

    #[test]
    fn deleting_and_cutting_time_cut_the_clips_across_its_edges_and_close_the_gap() {
        for command in ["playlist.deleteTime", "playlist.cutTime"] {
            let mut s = song();
            let before = s.project.clone();
            assert_eq!(run(&mut s, "playlist.selectTime", json!({"start": 192, "end": 576}))["time"], json!([192, 576]));
            assert_eq!(s.inspect()["view"]["arrange"]["time"], json!([192, 576]));
            assert_eq!(run(&mut s, command, json!({})), json!({"start": 192, "end": 576}));
            // The clip across the whole range leaves two parts, the later one at the end of the list.
            assert_eq!(shapes(&s), [(0, 0, 192, 0), (1, 192, 192, 202), (2, 96, 96, 5), (3, 384, 384, 0), (0, 192, 192, 576)], "{command}");
            assert_eq!((fades(&s, 1), marks(&s)), ((0, 48), vec![576]), "the cut end loses its fade; the marker inside goes");
            assert_eq!(s.view.arrange.time, None, "the selected time is gone");
            // Only a cut fills the clipboard.
            assert_eq!(s.execute("playlist.pasteTime", &json!({"at": 0})).is_ok(), command == "playlist.cutTime");
            run(&mut s, "edit.undo", json!({}));
            run(&mut s, "edit.undo", json!({}));
            assert_eq!(s.project, before, "one undo step each");
        }
    }

    #[test]
    fn time_is_copied_pasted_and_opened_up_as_silence() {
        let mut s = song();
        let before = s.project.clone();
        run(&mut s, "playlist.copyTime", json!({"start": 192, "end": 576}));
        assert!(s.project == before && !s.can_undo(), "copying changes nothing");
        // Everything moves later by the copied length, then the parts that lay in the range land.
        let pasted = run(&mut s, "playlist.pasteTime", json!({"at": 0}));
        assert_eq!(pasted, json!({"start": 0, "end": 384, "clips": [5, 6, 7, 8]}));
        assert_eq!(shapes(&s)[..5], [(0, 384, 768, 0), (1, 768, 384, 10), (2, 480, 192, 5), (3, 624, 96, 0), (3, 1152, 384, 0)]);
        assert_eq!(shapes(&s)[5..], [(0, 0, 384, 192), (1, 192, 192, 10), (2, 0, 96, 101), (3, 48, 96, 0)]);
        assert_eq!((fades(&s, 6), marks(&s), s.view.arrange.time), ((48, 0), vec![684, 1344], Some((0, 384))));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");

        // Pasting inside a clip cuts it there; with no position, at the start of the time selection.
        run(&mut s, "playlist.selectTime", json!({"start": 900, "end": 1000}));
        run(&mut s, "playlist.pasteTime", json!({}));
        assert_eq!((shapes(&s)[4], shapes(&s)[5]), ((3, 768, 132, 0), (3, 1284, 252, 132)));
        run(&mut s, "edit.undo", json!({}));

        run(&mut s, "playlist.selectTime", json!({"start": 192, "end": 576}));
        run(&mut s, "playlist.insertSilence", json!({}));
        // Automation halves stay together. The pattern's right half is appended.
        let opened = [(0, 0, 192, 0), (1, 768, 384, 10), (2, 96, 96, 5), (2, 576, 96, 101), (3, 624, 96, 0), (3, 1152, 384, 0), (0, 576, 576, 192)];
        assert_eq!((shapes(&s), fades(&s, 1), marks(&s)), (opened.to_vec(), (48, 48), vec![684, 1344]));
        assert_eq!(s.view.arrange.time, Some((192, 576)), "the selection is the silence");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one undo step");

        assert_eq!(run(&mut s, "playlist.loopSelection", json!({})), json!({"start": 192, "end": 576}));
        assert_eq!(s.loop_range, Some((192, 576)));
        assert_eq!(run(&mut s, "playlist.selectClipsInTime", json!({}))["clips"], json!([0, 1, 2, 3]));
        assert_eq!(s.view.composer.select.take(), Some(vec![0, 1, 2, 3]), "the playlist is told");
        assert_eq!(
            run(&mut s, "playlist.selectClipsInTime", json!({"start": 768, "end": 769}))["clips"],
            json!([4]),
            "a clip that ends where the range starts is outside"
        );

        for bad in [json!({"start": 5}), json!({"end": 5}), json!({"start": 9, "end": 9}), json!({"start": 9, "end": 3})] {
            assert!(s.execute("playlist.selectTime", &bad).is_err(), "{bad}");
        }
        assert_eq!(run(&mut s, "playlist.selectTime", json!({}))["time"], Value::Null);
        for command in ["cutTime", "copyTime", "deleteTime", "insertSilence", "loopSelection", "selectClipsInTime"] {
            assert!(s.execute(&format!("playlist.{command}"), &json!({})).is_err(), "{command} with no time selected");
        }
        assert!(Session::default().execute("playlist.pasteTime", &json!({"at": 0})).is_err(), "nothing is copied");
        assert_eq!(s.project, before);
    }

    #[test]
    fn the_time_of_the_clips_or_the_range_in_sight_is_selected() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 96, "len": 192}));
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 240, "len": 96}));
        run(&mut s, "transport.loop", json!({"start": 0, "end": 48}));
        run(&mut s, "playlist.zoomFit", json!({}));
        let (project, show, undo) = (s.project.clone(), s.view.arrange.show, s.history().0.len());
        // The clips win over the range.
        assert_eq!(run(&mut s, "playlist.selectSpan", json!({"clips": [0, 1], "start": 384, "end": 1152}))["time"], json!([96, 336]));
        assert_eq!((s.loop_range, &s.project, s.view.arrange.show, s.history().0.len()), (Some((0, 48)), &project, show, undo), "only the selection changes");
        assert_eq!(run(&mut s, "playlist.loopSelection", json!({})), json!({"start": 96, "end": 336}));
        let undo = s.history().0.len();
        assert_eq!(run(&mut s, "playlist.selectSpan", json!({"clips": [], "start": 384, "end": 1152}))["time"], json!([384, 1152]));
        assert_eq!((s.loop_range, &s.project, s.view.arrange.show, s.history().0.len()), (Some((96, 336)), &project, show, undo));
        for bad in [json!({}), json!({"clips": []}), json!({"start": 5, "end": 5}), json!({"clips": [9]})] {
            assert!(s.execute("playlist.selectSpan", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.view.arrange.time, Some((384, 1152)), "a refused call keeps the selection");
    }

    #[test]
    fn invalid_in_sight_preserves_clips_even_when_alone() {
        let mut s = song();
        let before = s.project.clips.clone();
        for id in ["playlist.removeClips", "playlist.split"] {
            let result = s.execute(id, &json!({"clips": [0], "tick": 96, "alone": true, "inSight": "yes"}));
            assert!(matches!(result, Err(Error::BadParam(_))), "{id}: {result:?}");
            assert_eq!(s.project.clips, before);
        }
    }

    #[test]
    fn invalid_cut_preserves_the_clipboard() {
        let mut s = song();
        run(&mut s, "playlist.copyClips", json!({"clips": [1]}));
        assert!(matches!(s.execute("playlist.cutClips", &json!({"clips": [2], "alone": "yes"})), Err(Error::BadParam(_))));
        run(&mut s, "playlist.pasteClips", json!({"at": 1000}));
        assert_eq!(shapes(&s)[5..], [(1, 1000, 384, 10)]);
    }

    #[test]
    fn invalid_or_folded_destination_preserves_clip_positions() {
        let mut s = song();
        let track = s.project.clips[0].track + 1;
        run(&mut s, "playlist.groupTracks", json!({"from": track, "to": track}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "folded": true}));
        for sight in [json!(1), json!("yes")] {
            let result = s.execute("playlist.moveClips", &json!({"clips": [0], "dtrack": 1, "inSight": sight}));
            assert!(matches!(result, Err(Error::BadParam(_))), "{sight}: {result:?}");
            assert_eq!(s.project.clips[0].track, track - 1);
        }
    }

    #[test]
    fn clips_are_cut_copied_and_pasted_as_a_block() {
        let mut s = song();
        assert!(s.execute("playlist.pasteClips", &json!({})).is_err(), "nothing is copied");
        assert_eq!(run(&mut s, "playlist.copyClips", json!({"clips": [2, 1]}))["copied"], 2);
        assert!(!s.can_undo());
        // The block keeps its shape: the earliest clip lands at `at`, the topmost on `track`.
        assert_eq!(run(&mut s, "playlist.pasteClips", json!({"at": 1000}))["clips"], json!([5, 6]));
        assert_eq!(shapes(&s)[5..], [(1, 1288, 384, 10), (2, 1000, 192, 5)]);
        assert_eq!(run(&mut s, "playlist.pasteClips", json!({"at": 0, "track": 7}))["clips"], json!([7, 8]));
        assert_eq!((shapes(&s)[7..].to_vec(), fades(&s, 7)), (vec![(7, 288, 384, 10), (8, 0, 192, 5)], (48, 48)));
        let last = s.project.tracks.len() - 1;
        run(&mut s, "playlist.pasteClips", json!({"at": 0, "track": last}));
        assert_eq!(shapes(&s)[9..].iter().map(|c| c.0).collect::<Vec<_>>(), [last, last], "it stops at the last track");
        // With no position it lands at the playhead.
        s.with_renderer(|r| r.seek(96.0));
        run(&mut s, "playlist.pasteClips", json!({}));
        assert_eq!(shapes(&s)[12], (2, 96, 192, 5));

        let count = s.project.clips.len();
        assert_eq!(run(&mut s, "playlist.cutClips", json!({"clips": [0]}))["copied"], 1);
        assert_eq!(s.project.clips.len(), count - 1);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.clips.len(), count, "a cut is one undo step");
        run(&mut s, "playlist.track", json!({"track": 4, "locked": true}));
        let before = s.project.clone();
        run(&mut s, "playlist.pasteClips", json!({"at": 0, "track": null}));
        run(&mut s, "edit.undo", json!({}));
        for bad in [json!({"track": 4}), json!({"track": 999}), json!({"track": -1})] {
            assert!(s.execute("playlist.pasteClips", &bad).is_err(), "{bad}");
        }
        assert!(s.execute("playlist.copyClips", &json!({"clips": [99]})).is_err() && s.execute("playlist.cutClips", &json!({})).is_err());
        assert_eq!(s.project, before);
    }

    #[test]
    fn paste_time_checks_only_tracks_where_a_clip_will_land() {
        let mut s = Session::default();
        for track in 0..2 {
            run(&mut s, "pattern.add", json!({"name": "Twin"}));
            run(&mut s, "playlist.addClip", json!({"track": track, "pattern": track + 1, "start": 0}));
        }
        assert_eq!(s.project.patterns[1], s.project.patterns[2]);
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 1]}));
        run(&mut s, "playlist.groupTracks", json!({"from": 1, "to": 1}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "folded": true}));
        let paste = json!({"at": 0, "inSight": true});
        let before = s.project.clone();
        assert!(matches!(s.execute("playlist.pasteTime", &paste), Err(Error::BadParam(_))));
        assert_eq!(s.project, before);

        run(&mut s, "pattern.remove", json!({"pattern": 2}));
        let paste_survivor = |s: &mut Session| {
            let result = run(s, "playlist.pasteTime", paste.clone());
            assert_eq!(result["clips"], json!([1]));
            assert_eq!(s.project.clips[0].start, s.clips.len);
            assert_eq!((s.project.clips[1].track, s.project.clips[1].start), (0, 0));
        };
        paste_survivor(&mut s);
        run(&mut s, "edit.undo", json!({}));

        // A failed script restores the song the copies came from, including which twin was deleted.
        let failing = "file.new {}\nplaylist.moveTrack {\"track\": 9999, \"to\": 0}";
        assert!(matches!(s.execute("script.run", &json!({"text": failing})), Err(Error::Io(reason)) if reason.starts_with("line 2:")));
        paste_survivor(&mut s);
    }

    #[test]
    fn paste_time_does_not_substitute_an_equal_pattern() {
        for removed in [1, 2] {
            let mut s = Session::default();
            for track in 0..2 {
                run(&mut s, "pattern.add", json!({"name": "Twin"}));
                run(&mut s, "playlist.addClip", json!({"track": track, "pattern": track + 1, "start": 0}));
            }
            run(&mut s, "playlist.copyTime", json!({"start": 0, "end": 192}));
            run(&mut s, "pattern.remove", json!({"pattern": removed}));
            let result = run(&mut s, "playlist.pasteTime", json!({"at": 0}));
            assert_eq!(result["clips"], json!([1]));
            assert_eq!(s.project.clips[0].start, 192);
            assert_eq!(s.project.clips[1].track, 2 - removed);
            assert_eq!(s.project.clips[1].source, ClipSource::Pattern { index: 1 });
        }
    }

    #[test]
    fn copied_patterns_follow_the_project_in_history() {
        for redo in [false, true] {
            let mut s = Session::default();
            run(&mut s, "playlist.addClip", json!({"track": 0, "pattern": 0, "start": 0}));
            // The script replaces an unsaved project with another. The two have equal patterns
            // but distinct IDs, and going back and forth leaves the clipboard in hand.
            let script = "file.new {}\nplaylist.addClip {\"track\": 0, \"pattern\": 0, \"start\": 192}";
            run(&mut s, "script.run", json!({"text": script}));
            if redo {
                run(&mut s, "edit.undo", json!({}));
            }
            run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
            let step = if redo { "edit.redo" } else { "edit.undo" };
            assert_eq!(run(&mut s, step, json!({}))["changed"], true);
            let pasted = run(&mut s, "playlist.pasteClips", json!({"at": 384}));
            assert_eq!(pasted["clips"], json!([1]));
            assert_eq!(s.project.clips[1].source, ClipSource::Pattern { index: 0 });
        }
    }

    #[test]
    fn copied_patterns_survive_reopening_the_project() {
        let mut s = Session::default();
        run(&mut s, "pattern.add", json!({"name": "Verse"}));
        run(&mut s, "playlist.addClip", json!({"track": 0, "pattern": 1, "start": 0}));
        run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
        let saved = (*s.project).clone();
        s.replace_project(saved, None).unwrap();
        for command in ["playlist.pasteClips", "playlist.pasteTime"] {
            let result = run(&mut s, command, json!({"at": 0}));
            let pasted = result["clips"][0].as_u64().unwrap() as usize;
            assert_eq!(s.project.clips[pasted].source, ClipSource::Pattern { index: 1 });
        }
    }

    #[test]
    fn pasted_clips_find_what_they_played_or_stay_away() {
        let mut s = Session::default();
        for name in ["A", "B", "C"] {
            run(&mut s, "pattern.add", json!({"name": name}));
        }
        run(&mut s, "channel.step", json!({"pattern": 2, "step": 4}));
        run(&mut s, "automation.add", json!({"target": {"type": "tempo"}}));
        for (track, source) in [("pattern", 2), ("pattern", 3), ("automation", 0)].into_iter().enumerate() {
            let mut clip = json!({"track": track, "start": 0});
            clip[source.0] = json!(source.1);
            run(&mut s, "playlist.addClip", clip);
        }
        let pasted = |s: &mut Session| {
            let clips = run(s, "playlist.pasteClips", json!({"at": 768}))["clips"].as_array().unwrap().clone();
            clips.iter().map(|i| s.project.clips[i.as_u64().unwrap() as usize].source.clone()).collect::<Vec<_>>()
        };
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 1, 2]}));
        // A goes, and B and C are one place up: the copies still play B and C.
        run(&mut s, "pattern.remove", json!({"pattern": 1}));
        assert_eq!(pasted(&mut s), [ClipSource::Pattern { index: 1 }, ClipSource::Pattern { index: 2 }, ClipSource::Automation { index: 0 }]);
        // C and the automation clip go: what played them is left out, and nothing takes their place.
        run(&mut s, "pattern.remove", json!({"pattern": 2}));
        run(&mut s, "automation.remove", json!({"automation": 0}));
        assert_eq!(pasted(&mut s), [ClipSource::Pattern { index: 1 }]);
        // Copied anew and edited where it is, B is still B.
        run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
        run(&mut s, "channel.step", json!({"pattern": 1, "step": 8}));
        assert_eq!(pasted(&mut s), [ClipSource::Pattern { index: 1 }]);
        // With B gone there is nothing to paste: the command says so and changes nothing, until an undo brings B back.
        run(&mut s, "pattern.remove", json!({"pattern": 1}));
        let before = s.project.clone();
        for command in ["playlist.pasteClips", "playlist.pasteTime"] {
            let refused = s.execute(command, &json!({"at": 0})).unwrap_err();
            assert!(matches!(&refused, Error::NotFound(m) if m.contains("nothing to paste")), "{command}: {refused}");
        }
        assert_eq!(s.project, before);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(pasted(&mut s), [ClipSource::Pattern { index: 1 }]);
    }

    #[test]
    fn a_pasted_audio_clip_skips_a_synth_that_took_its_samplers_id() {
        let mut s = Session::default();
        let sampler = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].clone();
        let id = s.project.channels[sampler.as_u64().unwrap() as usize].id;
        run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "audio": sampler}));
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "pattern": 0}));
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 1]}));
        run(&mut s, "channel.remove", json!({"channel": sampler}));
        let synth = run(&mut s, "channel.add", json!({"kind": "triple-osc"}))["channel"].clone();
        assert_eq!(s.project.channels[synth.as_u64().unwrap() as usize].id, id, "the synth takes the sampler's id");
        let clips = run(&mut s, "playlist.pasteClips", json!({"at": 768}))["clips"].as_array().unwrap().clone();
        let sources = clips.iter().map(|i| s.project.clips[i.as_u64().unwrap() as usize].source.clone()).collect::<Vec<_>>();
        assert_eq!(sources, [ClipSource::Pattern { index: 0 }], "the pattern clip still lands");
    }

    #[test]
    fn clips_copied_in_one_song_never_play_what_another_has_in_their_place() {
        // Each song has a pattern, a sampler and a tempo curve in the same places and under the same names.
        let song = |sample: &str, step: u32, tempo: f32| {
            let mut s = Session::default();
            run(&mut s, "channel.step", json!({"pattern": 0, "step": step}));
            let sampler = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].as_u64().unwrap() as usize;
            s.edit().channels[sampler].plugin.sample = sample.into();
            run(&mut s, "automation.add", json!({"target": {"type": "tempo"}, "points": [[0, tempo]]}));
            ((*s.project).clone(), sampler)
        };
        let (first, sampler) = song("vocal.wav", 0, 0.2);
        let mut s = Session::default();
        let open = |s: &mut Session, project: &Project, path: &str| drop(s.replace_project(project.clone(), Some(path.into())).unwrap());
        open(&mut s, &first, "first.loopproj");
        for (track, (kind, index)) in [("audio", sampler), ("pattern", 0), ("automation", 0)].into_iter().enumerate() {
            let mut clip = json!({"track": track, "start": 0});
            clip[kind] = json!(index);
            run(&mut s, "playlist.addClip", clip);
        }
        let sources: Vec<_> = s.project.clips.iter().map(|c| c.source.clone()).collect();
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 1, 2]}));

        open(&mut s, &song("snare.wav", 4, 0.8).0, "second.loopproj");
        let before = s.project.clone();
        for command in ["playlist.pasteClips", "playlist.pasteTime"] {
            let refused = s.execute(command, &json!({"at": 0}));
            assert!(matches!(&refused, Err(Error::NotFound(m)) if m.contains("nothing to paste")), "{command}: {refused:?}");
            assert_eq!(s.project, before);
        }
        // What the other song has too is pasted.
        open(&mut s, &song("vocal.wav", 4, 0.8).0, "second.loopproj");
        run(&mut s, "playlist.pasteClips", json!({"at": 0}));
        assert_eq!(s.project.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>(), sources[..1]);
        // The song they were copied in, opened again as it was before an edit of each, still has them all.
        open(&mut s, &song("vocal take 2.wav", 4, 0.8).0, "first.loopproj");
        run(&mut s, "playlist.pasteClips", json!({"at": 0}));
        assert_eq!(s.project.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>(), sources);
    }

    #[test]
    fn clips_pasted_in_another_song_need_the_same_instrument_and_take_there() {
        use loopcraft_project::{Plugin, PluginKind};
        // A pattern and a curve of a parameter of the first channel, and a take of a shared capture file.
        let song = |instrument: PluginKind, part: (u16, u16)| {
            let mut s = Session::default();
            s.edit().channels[0].plugin = Plugin::new(instrument);
            let first = s.project.channels[0].id;
            run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
            let sampler = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].as_u64().unwrap() as usize;
            s.edit().channels[sampler].plugin.sample = "capture.wav".into();
            s.edit().channels[sampler].plugin.part = Some(part);
            run(&mut s, "automation.add", json!({"target": {"type": "channel-param", "channel": first, "param": 0}, "points": [[0, 0.5]]}));
            ((*s.project).clone(), sampler)
        };
        let (first, sampler) = song(PluginKind::TripleOsc, (0, 1));
        let mut s = Session::default();
        let open = |s: &mut Session, project: &Project, path: &str| drop(s.replace_project(project.clone(), Some(path.into())).unwrap());
        open(&mut s, &first, "first.loopproj");
        for (track, (kind, index)) in [("audio", sampler), ("pattern", 0), ("automation", 0)].into_iter().enumerate() {
            let mut clip = json!({"track": track, "start": 0});
            clip[kind] = json!(index);
            run(&mut s, "playlist.addClip", clip);
        }
        let sources: Vec<_> = s.project.clips.iter().map(|c| c.source.clone()).collect();
        run(&mut s, "playlist.copyClips", json!({"clips": [0, 1, 2]}));

        // Equal notes and curve on another instrument, and the same take; then the same instrument and another take.
        for (other, landed) in [(song(PluginKind::Pluck, (0, 1)).0, &sources[..1]), (song(PluginKind::TripleOsc, (2, 1)).0, &sources[1..])] {
            for command in ["playlist.pasteClips", "playlist.pasteTime"] {
                open(&mut s, &other, "second.loopproj");
                run(&mut s, command, json!({"at": 0}));
                assert_eq!(s.project.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>(), landed, "{command}");
            }
        }
    }

    #[test]
    fn clips_pasted_in_another_song_need_the_same_layers_preset_and_effect_there() {
        use loopcraft_project::{Plugin, PluginKind, soundfont};
        // A pattern on a SoundFont channel with what is layered under it, and a mix and a switch curve
        // of the effect in insert 1's first slot.
        let song = |child: Option<PluginKind>, preset: f32, effect: &str| {
            let mut s = Session::default();
            let mut font = Plugin::new(PluginKind::SoundFont);
            font.sample = "font.sf2".into();
            font.set(soundfont::PRESET, preset);
            s.edit().channels[0].plugin = font;
            run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
            if let Some(kind) = child {
                let index = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].as_u64().unwrap() as usize;
                s.edit().channels[index].plugin = Plugin::new(kind);
                run(&mut s, "channel.layer", json!({"channel": 0, "children": [index]}));
            }
            run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": effect}));
            for target in ["effect-mix", "effect-enabled"] {
                run(&mut s, "automation.add", json!({"target": {"type": target, "insert": 1, "slot": 0}, "points": [[0, 0.5]]}));
            }
            for clip in &mut s.edit().automation {
                clip.name = "Wet".into();
            }
            (*s.project).clone()
        };
        let base = song(Some(PluginKind::Pluck), 1.0, "filter");
        let curves = |s: &Session| s.project.clips.iter().filter(|c| matches!(c.source, ClipSource::Automation { .. })).count();
        let patterns = |s: &Session| s.project.clips.iter().filter(|c| matches!(c.source, ClipSource::Pattern { .. })).count();
        // (copied in, pasted in, patterns and curves that land)
        let cases = [
            (&base, base.clone(), (1, 2)),
            (&base, song(Some(PluginKind::TripleOsc), 1.0, "filter"), (0, 2)),
            (&base, song(None, 1.0, "filter"), (0, 2)),
            (&song(None, 1.0, "filter"), base.clone(), (0, 2)),
            (&base, song(Some(PluginKind::Pluck), 2.0, "filter"), (0, 2)),
            (&base, song(Some(PluginKind::Pluck), 1.0, "delay"), (1, 0)),
        ];
        for (i, (from, to, landed)) in cases.into_iter().enumerate() {
            let mut s = Session::default();
            drop(s.replace_project(from.clone(), Some("first.loopproj".into())).unwrap());
            for (track, (kind, index)) in [("pattern", 0), ("automation", 0), ("automation", 1)].into_iter().enumerate() {
                let mut clip = json!({"track": track, "start": 0});
                clip[kind] = json!(index);
                run(&mut s, "playlist.addClip", clip);
            }
            run(&mut s, "playlist.copyClips", json!({"clips": [0, 1, 2]}));
            for command in ["playlist.pasteClips", "playlist.pasteTime"] {
                drop(s.replace_project(to.clone(), Some("second.loopproj".into())).unwrap());
                run(&mut s, command, json!({"at": 0}));
                assert_eq!((patterns(&s), curves(&s)), landed, "case {i}: {command}");
            }
        }
    }

    #[test]
    fn another_song_saved_over_the_file_of_copied_clips_is_not_their_song() {
        let dir = std::env::temp_dir().join(format!("loopcraft-saved-over-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let first = dir.join("first.loopproj").to_string_lossy().into_owned();
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
        run(&mut s, "file.saveAs", json!({"path": first}));
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
        // Another song, its pattern named the same with other notes, saved over the first's file.
        let mut other = Session::default();
        run(&mut other, "channel.step", json!({"pattern": 0, "step": 4}));
        drop(s.replace_project((*other.project).clone(), Some(dir.join("second.loopproj").to_string_lossy().into_owned())).unwrap());
        run(&mut s, "file.saveAs", json!({"path": first}));
        for reverted in [false, true] {
            if reverted {
                run(&mut s, "file.revert", json!({}));
            }
            for command in ["playlist.pasteClips", "playlist.pasteTime"] {
                assert!(s.execute(command, &json!({"at": 0})).is_err(), "reverted {reverted}: {command}");
                assert!(s.project.clips.is_empty(), "reverted {reverted}: {command}");
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clips_copied_before_a_save_still_find_their_song_after_revert() {
        let dir = std::env::temp_dir().join(format!("loopcraft-copied-before-save-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
        run(&mut s, "channel.step", json!({"pattern": 0, "step": 4}));
        // Saved the first time, then as another file: reverted, each is still the song the clip was copied in.
        for name in ["song.loopproj", "song 2.loopproj"] {
            run(&mut s, "file.saveAs", json!({"path": dir.join(name)}));
            run(&mut s, "file.revert", json!({}));
            for command in ["playlist.pasteClips", "playlist.pasteTime"] {
                let clips = s.project.clips.len();
                run(&mut s, command, json!({"at": 0}));
                assert_eq!(s.project.clips.len(), clips + 1, "{name}: {command}");
                run(&mut s, "edit.undo", json!({}));
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn clips_pasted_in_another_song_need_the_same_layer_visits_cuts_and_send_there() {
        use loopcraft_project::{Plugin, PluginKind, Project, Send, drum_pads, slicer};
        // A pattern on the first of `kinds`, the others layered as `layers` says (by their place in
        // `kinds`), and a curve of the send of insert 1 to insert 2.
        let song = |kinds: &[PluginKind], layers: &[(usize, &[usize])], edit: &dyn Fn(&mut Project)| {
            let mut s = Session::default();
            run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
            s.edit().channels[0].plugin = Plugin::new(kinds[0]);
            let mut at = vec![0];
            for kind in &kinds[1..] {
                let index = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].as_u64().unwrap() as usize;
                s.edit().channels[index].plugin = Plugin::new(*kind);
                at.push(index);
            }
            for (parent, children) in layers {
                let ids = children.iter().map(|&c| s.project.channels[at[c]].id).collect();
                s.edit().channels[at[*parent]].settings.layer = ids;
            }
            s.edit().mixer[1].sends.push(Send { to: 2, level: 1.0, sidechain: false });
            edit(s.edit());
            run(&mut s, "automation.add", json!({"target": {"type": "send-level", "insert": 1, "to": 2}, "points": [[0, 0.5]], "name": "Send"}));
            (*s.project).clone()
        };
        let four = [PluginKind::TripleOsc, PluginKind::Pluck, PluginKind::Pluck, PluginKind::Pluck];
        let diamond = song(&four, &[(0, &[1, 2]), (1, &[3]), (2, &[3])], &|_| {});
        // Ten channels, each layered under the one before: the renderer stops before the ninth.
        let chain = |last: usize| {
            let mut kinds = [PluginKind::Pluck; 10];
            kinds[last] = PluginKind::TripleOsc;
            let layers: Vec<(usize, Vec<usize>)> = (0..9).map(|i| (i, vec![i + 1])).collect();
            song(&kinds, &layers.iter().map(|(p, c)| (*p, &c[..])).collect::<Vec<_>>(), &|_| {})
        };
        let cut = |kind: PluginKind, edit: &dyn Fn(&mut Plugin)| {
            song(&[kind], &[], &|p: &mut Project| {
                p.channels[0].plugin.sample = "loop.wav".into();
                p.channels[0].plugin.samples = vec!["kick.wav".into()];
                edit(&mut p.channels[0].plugin);
            })
        };
        let sidechain = |p: &mut Project| p.mixer[1].sends[0].sidechain = true;
        // (copied in, pasted in, whether the pattern and the curve land)
        let cases = [
            (diamond.clone(), diamond.clone(), (true, true)),
            (diamond.clone(), song(&four, &[(0, &[1, 2, 3])], &|_| {}), (false, true)),
            (chain(9), chain(8), (true, true)),
            (chain(9), chain(7), (false, true)),
            (cut(PluginKind::Slicer, &|_| {}), cut(PluginKind::Slicer, &|p| assert!(p.set(slicer::SLICES, p.get(slicer::SLICES) + 1.0))), (false, true)),
            (cut(PluginKind::DrumPads, &|_| {}), cut(PluginKind::DrumPads, &|p| assert!(p.set(drum_pads::START, 0.25))), (false, true)),
            (
                cut(PluginKind::DrumPads, &|p| assert!(p.set(drum_pads::START, 0.25))),
                cut(PluginKind::DrumPads, &|p| assert!(p.set(drum_pads::START, 0.25))),
                (true, true),
            ),
            (song(&four[..1], &[], &|_| {}), song(&four[..1], &[], &sidechain), (true, false)),
        ];
        for (i, (from, to, landed)) in cases.into_iter().enumerate() {
            let mut s = Session::default();
            drop(s.replace_project(from, Some("first.loopproj".into())).unwrap());
            run(&mut s, "playlist.addClip", json!({"track": 0, "start": 0, "pattern": 0}));
            run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0, "automation": 0}));
            run(&mut s, "playlist.copyClips", json!({"clips": [0, 1]}));
            for command in ["playlist.pasteClips", "playlist.pasteTime"] {
                drop(s.replace_project(to.clone(), Some("second.loopproj".into())).unwrap());
                drop(s.execute(command, &json!({"at": 0})));
                let has = |pattern: bool| s.project.clips.iter().any(|c| matches!(c.source, ClipSource::Pattern { .. }) == pattern);
                assert_eq!((has(true), has(false)), landed, "case {i}: {command}");
            }
        }
    }

    #[test]
    fn a_song_saved_over_the_file_of_copied_clips_by_another_path_or_in_a_failed_save_is_not_their_song() {
        let dir = std::env::temp_dir().join(format!("loopcraft-saved-over-as-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let first = dir.join("first.loopproj").to_string_lossy().into_owned();
        // The same file by another path.
        let alias = dir.join("sub").join("..").join("first.loopproj").to_string_lossy().into_owned();
        let mut other = Session::default();
        run(&mut other, "channel.step", json!({"pattern": 0, "step": 4}));
        let other = (*other.project).clone();
        let copied = || {
            let mut s = Session::default();
            run(&mut s, "channel.step", json!({"pattern": 0, "step": 0}));
            run(&mut s, "file.saveAs", json!({"path": first}));
            run(&mut s, "playlist.addClip", json!({"start": 0}));
            run(&mut s, "playlist.copyClips", json!({"clips": [0]}));
            drop(s.replace_project(other.clone(), Some(dir.join("second.loopproj").to_string_lossy().into_owned())).unwrap());
            s
        };
        let pastes = |s: &mut Session, path: &str| {
            run(s, "file.open", json!({"path": path}));
            ["playlist.pasteClips", "playlist.pasteTime"].map(|command| {
                let pasted = s.execute(command, &json!({"at": 0})).is_ok();
                drop(s.execute("edit.undo", &json!({})));
                pasted
            })
        };
        // The source song opened again by the other path is still theirs.
        assert_eq!(pastes(&mut copied(), &alias), [true; 2]);
        // Another song saved over it by the other path is not.
        let mut s = copied();
        run(&mut s, "file.saveAs", json!({"path": alias}));
        assert_eq!(pastes(&mut s, &first), [false; 2]);
        // Nor is one whose save replaced the file and then failed (its folder was not flushed); a
        // save that failed before that left the file theirs.
        for replaced in [true, false] {
            let mut s = copied();
            if replaced {
                std::fs::write(&first, serde_json::to_vec(&other).unwrap()).unwrap();
            }
            let failed = crate::commands::finish_write(&mut s, alias.clone(), Err(std::io::Error::other("not flushed")), replaced);
            assert!(failed.is_err());
            assert_eq!(pastes(&mut s, &first), [!replaced; 2], "replaced {replaced}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_armed_track_follows_its_track_and_a_track_step_undone_disarms() {
        let mut s = Session::default();
        let armed = |s: &Session| s.view.arrange.armed;
        run(&mut s, "playlist.armTrack", json!({"track": 3, "on": true}));
        // A track inserted above moves it down; one below leaves it.
        run(&mut s, "playlist.insertTrack", json!({"track": 1}));
        assert_eq!(armed(&s), Some(4));
        run(&mut s, "playlist.insertTrack", json!({"track": 6}));
        assert_eq!(armed(&s), Some(4));
        // A track deleted above moves it up.
        run(&mut s, "playlist.deleteTrack", json!({"track": 0}));
        assert_eq!(armed(&s), Some(3));
        // Moved, it goes along; another moved past it steps it one way or the other.
        run(&mut s, "playlist.moveTrack", json!({"track": 3, "to": 7}));
        assert_eq!(armed(&s), Some(7));
        run(&mut s, "playlist.moveTrack", json!({"track": 1, "to": 9}));
        assert_eq!(armed(&s), Some(6));
        run(&mut s, "playlist.moveTrack", json!({"track": 8, "to": 2}));
        assert_eq!(armed(&s), Some(7));
        // An undo of another step leaves it; of a track step, or a redo of one, disarms.
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(armed(&s), Some(7));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((armed(&s), s.history().1.first().copied()), (None, Some("Move track")));
        run(&mut s, "playlist.armTrack", json!({"track": 2, "on": true}));
        run(&mut s, "edit.redo", json!({}));
        assert_eq!((armed(&s), s.history().0.last().copied()), (None, Some("Move track")));
        // Deleting the armed track disarms.
        run(&mut s, "playlist.armTrack", json!({"track": 2, "on": true}));
        run(&mut s, "playlist.deleteTrack", json!({"track": 2}));
        assert_eq!(armed(&s), None);
    }

    #[test]
    fn moving_the_armed_track_among_tracks_like_it_is_a_step_its_undo_disarms() {
        let mut s = Session::default();
        let empty = |s: &Session, t: usize| s.project.tracks.get(t).cloned() == Some(Track::default()) && s.project.clips.iter().all(|c| c.track != t);
        assert!(empty(&s, 20) && empty(&s, 22));
        run(&mut s, "playlist.armTrack", json!({"track": 20, "on": true}));
        let project = s.project.clone();
        run(&mut s, "playlist.moveTrack", json!({"track": 20, "to": 22}));
        // The project is as it was, but the arm went along: Move track is a step.
        assert_eq!((*s.project == *project, s.view.arrange.armed, s.history().0.last().copied()), (true, Some(22), Some("Move track")));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.view.arrange.armed, s.history().1.first().copied()), (None, Some("Move track")));
        run(&mut s, "playlist.armTrack", json!({"track": 20, "on": true}));
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(s.view.arrange.armed, None);
    }

    #[test]
    fn a_scripts_track_edits_keep_the_arm_on_its_track_and_its_undo_or_failure_too() {
        let mut s = Session::default();
        run(&mut s, "playlist.track", json!({"track": 3, "name": "Vox"}));
        run(&mut s, "playlist.armTrack", json!({"track": 3, "on": true}));
        let vox = |s: &Session| s.view.arrange.armed.and_then(|t| s.project.tracks.get(t)).map(|t| t.name.clone());
        run(&mut s, "script.run", json!({"text": "playlist.insertTrack {\"track\": 0}"}));
        assert_eq!((vox(&s), s.view.arrange.armed, s.history().0.last().copied()), (Some("Vox".into()), Some(4), Some(crate::scripts::LABEL)));
        // The script's step undone or redone disarms, every time.
        for step in ["edit.undo", "edit.redo", "edit.undo", "edit.redo"] {
            let row = if step == "edit.undo" { 4 } else { 3 };
            run(&mut s, "playlist.armTrack", json!({"track": row, "on": true}));
            run(&mut s, step, json!({}));
            assert_eq!(s.view.arrange.armed, None, "{step}");
        }
        // One that leaves the tracks where they were keeps it.
        run(&mut s, "playlist.armTrack", json!({"track": 4, "on": true}));
        run(&mut s, "script.run", json!({"text": "transport.tempo {\"bpm\": 100}"}));
        for step in ["edit.undo", "edit.redo"] {
            run(&mut s, step, json!({}));
            assert_eq!(vox(&s), Some("Vox".into()), "{step}");
        }
        run(&mut s, "edit.undo", json!({}));
        // A script that fails after a track edit leaves the tracks and the arm as they were.
        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "playlist.armTrack", json!({"track": 3, "on": true}));
        let project = s.project.clone();
        let failing = "playlist.insertTrack {\"track\": 0}\nplaylist.moveTrack {\"track\": 9999, \"to\": 0}";
        assert!(s.execute("script.run", &json!({"text": failing})).is_err());
        assert_eq!((*s.project == *project, s.view.arrange.armed, vox(&s)), (true, Some(3), Some("Vox".into())));
    }

    fn vox(s: &Session) -> Option<String> {
        s.view.arrange.armed.and_then(|t| s.project.tracks.get(t)).map(|t| t.name.clone())
    }

    fn arm(s: &mut Session, track: usize) {
        run(s, "playlist.armTrack", json!({"track": track, "on": true}));
    }

    fn script(s: &mut Session, text: &str) -> crate::Result<Value> {
        s.execute("script.run", &json!({"text": text}))
    }

    #[test]
    fn a_failed_script_brings_back_the_step_before_it_still_disarming() {
        let mut s = Session::default();
        run(&mut s, "playlist.track", json!({"track": 3, "name": "Vox"}));
        arm(&mut s, 3);
        // A script that inserts above Vox, then one that starts a new project and fails: its
        // rollback brings back the first one's step, which still disarms.
        script(&mut s, "playlist.insertTrack {\"track\": 0}").unwrap();
        assert_eq!((s.view.arrange.armed, vox(&s)), (Some(4), Some("Vox".into())));
        assert!(script(&mut s, "file.new {}\nplaylist.moveTrack {\"track\": 9999, \"to\": 0}").is_err());
        assert_eq!((s.view.arrange.armed, vox(&s)), (Some(4), Some("Vox".into())));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.view.arrange.armed, None, "the insert went back: the arm must not stay on row 4");
    }

    #[test]
    fn a_tempo_script_after_a_track_script_undone_keeps_the_arm() {
        // A script that moves the armed track among tracks like it, disarmed by hand and undone:
        // a tempo-only script after it is not taken for it.
        let mut s = Session::default();
        arm(&mut s, 20);
        script(&mut s, "playlist.moveTrack {\"track\": 20, \"to\": 22}").unwrap();
        assert_eq!(s.view.arrange.armed, Some(22));
        run(&mut s, "playlist.armTrack", json!({"track": 22, "on": false}));
        run(&mut s, "edit.undo", json!({}));
        arm(&mut s, 20);
        script(&mut s, "transport.tempo {\"bpm\": 100}").unwrap();
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.view.arrange.armed, Some(20), "a tempo change undone keeps the arm");
    }

    #[test]
    fn a_script_that_undoes_a_track_step_disarms_when_undone_or_redone() {
        // A script that undoes a track insert made from the playlist undoes it as by hand: the
        // redo puts the inserted track back and the undo takes it away again, so each disarms.
        let mut s = Session::default();
        run(&mut s, "playlist.track", json!({"track": 3, "name": "Vox"}));
        run(&mut s, "playlist.insertTrack", json!({"track": 0}));
        script(&mut s, "edit.undo {}").unwrap();
        for (step, row) in [("edit.redo", 3), ("edit.undo", 4)] {
            arm(&mut s, row);
            assert_eq!(vox(&s), Some("Vox".into()), "{step}");
            run(&mut s, step, json!({}));
            assert_eq!(s.view.arrange.armed, None, "{step} from row {row}");
        }
    }

    #[test]
    fn tracks_are_inserted_deleted_and_moved_with_their_clips() {
        let mut s = song();
        for (track, name) in ["A", "B", "C", "D"].into_iter().enumerate() {
            run(&mut s, "playlist.track", json!({"track": track, "name": name}));
        }
        let tracks = |s: &Session| s.project.clips.iter().map(|c| c.track).collect::<Vec<_>>();
        let names = |s: &Session| s.project.tracks.iter().take(5).map(|t| t.name.clone()).collect::<Vec<_>>().join(",");
        let count = s.project.tracks.len();
        assert_eq!(run(&mut s, "playlist.insertTrack", json!({"track": 2}))["track"], 2);
        assert_eq!((tracks(&s), names(&s), s.project.tracks.len()), (vec![0, 1, 3, 4, 4], "A,B,,C,D".into(), count + 1));
        assert_eq!(run(&mut s, "playlist.insertTrack", json!({}))["track"], count + 1, "with no place, at the end");
        run(&mut s, "playlist.deleteTrack", json!({"track": count + 1}));

        assert_eq!(run(&mut s, "playlist.moveTrack", json!({"track": 0, "to": 3}))["track"], 3);
        assert_eq!((tracks(&s), names(&s)), (vec![3, 0, 2, 4, 4], "B,,C,A,D".into()));
        run(&mut s, "playlist.moveTrack", json!({"track": 4, "to": 1}));
        assert_eq!((tracks(&s), names(&s)), (vec![4, 0, 3, 1, 1], "B,D,,C,A".into()));
        let revision = s.revision;
        run(&mut s, "playlist.moveTrack", json!({"track": 1, "to": 1}));
        assert_eq!(s.revision, revision, "a move that goes nowhere is no edit");

        // The clips on a deleted track go with it; later tracks move up.
        run(&mut s, "playlist.deleteTrack", json!({"track": 1}));
        assert_eq!((tracks(&s), names(&s), s.project.tracks.len()), (vec![3, 0, 2], "B,,C,A,".into(), count));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(tracks(&s), [4, 0, 3, 1, 1], "one undo step");

        run(&mut s, "playlist.track", json!({"track": 0, "height": "large"}));
        assert_eq!((s.project.tracks[0].height, s.inspect()["project"]["tracks"][0]["height"].clone()), (80.0, json!(80.0)));
        let before = s.project.clone();
        let bad = [
            ("playlist.track", json!({"track": 0, "name": "X", "height": "huge"})),
            ("playlist.insertTrack", json!({"track": 999})),
            ("playlist.deleteTrack", json!({"track": 999})),
            ("playlist.deleteTrack", json!({})),
            ("playlist.moveTrack", json!({"track": 0})),
            ("playlist.moveTrack", json!({"track": 0, "to": 999})),
            ("playlist.moveTrack", json!({"track": -1, "to": 0})),
        ];
        for (command, bad) in bad {
            assert!(s.execute(command, &bad).is_err(), "{command} {bad}");
        }
        assert_eq!(s.project, before, "a refused command changes nothing");

        s.edit().tracks.truncate(1);
        assert!(s.execute("playlist.deleteTrack", &json!({"track": 0})).is_err(), "the last track stays");
        s.edit().tracks.resize(MAX_TRACKS, Track::default());
        assert!(s.execute("playlist.insertTrack", &json!({"track": 0})).is_err(), "the playlist is full");
        // A project saved before tracks had heights loads with normal ones.
        let old: Track = serde_json::from_str(r#"{"name": "Old", "muted": true}"#).unwrap();
        assert_eq!((old.height, old.muted), (loopcraft_project::TRACK_H, true));
    }

    #[test]
    fn zooming_asks_the_playlist_to_show_a_stretch_of_the_song() {
        let mut s = song();
        assert!(s.execute("playlist.zoomSelection", &json!({})).is_err() && s.execute("playlist.zoomSelection", &json!({"clips": []})).is_err());
        run(&mut s, "playlist.zoomFit", json!({}));
        assert_eq!(s.view.arrange.show.take(), Some((0, 1152)));
        run(&mut s, "playlist.zoomSelection", json!({"clips": [3, 2]}));
        assert_eq!(s.view.arrange.show.take(), Some((96, 336)));
        run(&mut s, "playlist.selectTime", json!({"start": 384, "end": 768}));
        run(&mut s, "playlist.zoomSelection", json!({}));
        assert_eq!(s.view.arrange.show.take(), Some((384, 768)));
        assert!(s.execute("playlist.zoomSelection", &json!({"clips": [99]})).is_err());
        run(&mut Session::default(), "playlist.zoomFit", json!({}));
        assert!(!s.can_undo(), "the view is not a project edit");
    }

    #[test]
    fn replace_pattern_keeps_the_second_bar_and_undo_restores_only_that_occurrence() {
        let mut s = Session::default();
        s.edit().patterns[0].bars = 2;
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.addClip", json!({"start": 768}));
        run(&mut s, "playlist.setClip", json!({"clip": 1, "start": 1152, "offset": 384, "len": 384}));
        run(&mut s, "pattern.add", json!({}));
        run(&mut s, "channel.step", json!({"channel": 0, "step": 16}));
        let before = s.project.clone();
        run(&mut s, "playlist.setClip", json!({"clip": 1, "pattern": 1, "preserveTrim": true}));
        let mut expected = before.clips.clone();
        expected[1].source = ClipSource::Pattern { index: 1 };
        assert_eq!(s.project.clips, expected);
        let song = loopcraft_audio::render_offline(s.project.clone(), s.bank(), 8000, loopcraft_audio::PlayMode::Song, 0.0);
        assert!(song.peak() > 0.1, "only the second bar of the replacement has a note");
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before);

        run(&mut s, "playlist.setClip", json!({"clip": 1, "pattern": 1}));
        let clip = &s.project.clips[1];
        assert_eq!((clip.start, clip.offset, clip.len), (1152, 0, 768));
    }

    #[test]
    fn replace_pattern_validates_the_source_and_can_keep_an_untrimmed_clip_length() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "pattern.add", json!({}));
        s.edit().patterns[1].bars = 2;
        // A clip index may come written as a whole float, as before; a placement edit takes it.
        for (clip, start) in [(json!(0), 384), (json!(0.0), 768)] {
            run(&mut s, "playlist.setClip", json!({"clip": clip, "start": start}));
            assert_eq!(s.project.clips[0].start, start);
        }
        run(&mut s, "playlist.setClip", json!({"clip": 0, "start": 0}));
        for bad in [
            json!({"clip": -1, "pattern": 1}),
            json!({"clip": 0.5, "start": 96}),
            json!({"clip": -0.5, "start": 96}),
            json!({"clip": 1e30, "start": 96}),
            json!({"clip": 0, "preserveTrim": true}),
            json!({"clip": 0, "pattern": 2}),
            json!({"clip": 0, "pattern": 1, "preserveTrim": 1}),
        ] {
            assert!(s.execute("playlist.setClip", &bad).is_err());
        }
        let swap = json!({"clip": 0, "pattern": 1, "preserveTrim": true});
        s.edit().tracks[0].locked = true;
        assert!(s.execute("playlist.setClip", &swap).is_err());
        s.edit().tracks[0].locked = false;
        s.edit().clips[0].audio.frozen = 1;
        assert!(s.execute("playlist.setClip", &swap).is_err());
        s.edit().clips[0].audio.frozen = 0;
        run(&mut s, "playlist.setClip", swap.clone());
        let clip = &s.project.clips[0];
        assert_eq!((&clip.source, clip.offset, clip.len), (&ClipSource::Pattern { index: 1 }, 0, 384));
        s.edit().clips[0].source = ClipSource::Automation { index: 0 };
        assert!(s.execute("playlist.setClip", &swap).is_err());
    }

    #[test]
    fn an_automation_clip_gets_its_own_curve() {
        let mut s = Session::default();
        run(&mut s, "mixer.addEffect", json!({"insert": 1, "kind": "filter"}));
        run(&mut s, "automation.add", json!({"target": {"type": "effect-param", "insert": 1, "slot": 0, "param": 1}, "place": true}));
        run(&mut s, "automation.points", json!({"automation": 0, "points": [[0, 0.0], [384, 1.0]]}));
        s.edit().automation[0].favorite = true;
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 1536}));
        s.edit().clips[1].offset = 96;
        let placed = s.project.clips[1].clone();
        assert_eq!(placed.source, ClipSource::Automation { index: 0 });
        let before = s.project.clone();

        assert_eq!(run(&mut s, "playlist.makeUnique", json!({"clip": 1})), json!({"automation": 1}));
        assert_eq!(s.project.automation.len(), 2);
        let clip = &s.project.clips[1];
        assert_eq!((&clip.source, clip.start, clip.len, clip.offset), (&ClipSource::Automation { index: 1 }, placed.start, placed.len, placed.offset));
        let (a, b) = (&s.project.automation[0], &s.project.automation[1]);
        assert_eq!((&b.target, &b.points, &b.lfo, b.color), (&a.target, &a.points, &a.lfo, a.color), "the same curve");
        assert!(b.name != a.name && !b.favorite, "{}", b.name);

        run(&mut s, "automation.points", json!({"automation": 1, "points": [[0, 0.5]]}));
        assert_eq!(s.project.automation[0], before.automation[0], "the other placement's curve is untouched");
        assert_eq!((s.project.automation[1].points.len(), &s.project.clips[0]), (1, &before.clips[0]));
        let dir = std::env::temp_dir().join(format!("loopcraft-unique-curve-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        assert_eq!((&opened.project.automation, &opened.project.clips), (&s.project.automation, &s.project.clips), "a save and reopen keeps both curves");
        std::fs::remove_dir_all(dir).unwrap();

        run(&mut s, "edit.undo", json!({}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips), "one undo step");

        let track = s.project.clips[1].track;
        s.edit().tracks[track].locked = true;
        let refused = s.execute("playlist.makeUnique", &json!({"clip": 1})).unwrap_err();
        assert!(refused.to_string().contains("locked to its content"), "{refused}");
        assert_eq!((&s.project.automation, &s.project.clips), (&before.automation, &before.clips), "a refusal leaves nothing behind");
    }

    #[test]
    fn unique_automation_curve_names_survive_deletion() {
        let mut s = Session::default();
        run(&mut s, "automation.add", json!({"name": "Cutoff", "target": {"type": "tempo"}, "place": true}));
        run(&mut s, "automation.add", json!({"name": "Other", "target": {"type": "tempo"}}));
        run(&mut s, "playlist.addClip", json!({"automation": 0, "start": 384}));
        run(&mut s, "playlist.makeUnique", json!({"clip": 1}));
        run(&mut s, "automation.remove", json!({"automation": 1}));
        run(&mut s, "playlist.makeUnique", json!({"clip": 0}));
        assert_eq!(s.project.automation[1].name, "Cutoff #3");
        assert_eq!(s.project.automation[2].name, "Cutoff #4");
    }

    #[test]
    fn a_clip_gets_its_own_pattern_and_a_track_solos() {
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 0, "step": 4}));
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.addClip", json!({"start": 384}));
        assert_eq!(run(&mut s, "playlist.makeUnique", json!({"clip": 1}))["pattern"], 1);
        assert_eq!(s.project.clips.iter().map(|c| c.source.clone()).collect::<Vec<_>>(), [ClipSource::Pattern { index: 0 }, ClipSource::Pattern { index: 1 }]);
        assert_eq!((s.project.patterns.len(), s.pattern), (2, 1));
        assert_eq!(s.project.patterns[1].notes, s.project.patterns[0].notes);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.patterns.len(), &s.project.clips[1].source), (1, &ClipSource::Pattern { index: 0 }), "one undo step");
        let stray = Clip { source: ClipSource::Automation { index: 0 }, ..s.project.clips[0].clone() };
        s.edit().clips.push(stray);
        for bad in [json!({"clip": 2}), json!({"clip": 9}), json!({})] {
            assert!(s.execute("playlist.makeUnique", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project.patterns.len(), 1);

        let muted = |s: &Session| s.project.tracks.iter().enumerate().filter(|(_, t)| t.muted).map(|(i, _)| i).collect::<Vec<_>>();
        let others: Vec<usize> = (0..s.project.tracks.len()).filter(|i| *i != 2).collect();
        assert_eq!(run(&mut s, "playlist.soloTrack", json!({"track": 2}))["solo"], true);
        assert_eq!(muted(&s), others);
        assert_eq!(run(&mut s, "playlist.soloTrack", json!({"track": 2}))["solo"], false, "again restores");
        assert!(muted(&s).is_empty());
        run(&mut s, "playlist.track", json!({"track": 2, "muted": true}));
        run(&mut s, "playlist.soloTrack", json!({"track": 2}));
        assert_eq!(muted(&s), others, "soloing a muted track unmutes it");
        for bad in [json!({"track": 999}), json!({"track": -1}), json!({})] {
            assert!(s.execute("playlist.soloTrack", &bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_unique_copy_of_a_shared_trimmed_clip_lands_with_its_own_pattern() {
        let dir = std::env::temp_dir().join(format!("loopcraft-unique-copy-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 0, "step": 4}));
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "playlist.addClip", json!({"start": 384, "track": 1}));
        run(&mut s, "playlist.setClip", json!({"clip": 1, "start": 480, "len": 288, "offset": 96}));
        let (originals, pattern) = (s.project.clips.clone(), s.project.patterns[0].clone());

        let made = run(&mut s, "playlist.duplicateUnique", json!({"clip": 1, "start": 1536, "track": 2}));
        assert_eq!(made, json!({"clip": 2, "pattern": 1}));
        assert_eq!((s.project.clips.len(), s.project.patterns.len()), (3, 2), "one clip and one pattern added");
        assert_eq!(s.project.clips[..2], originals[..], "the originals stay as they were");
        let copy = Clip { source: ClipSource::Pattern { index: 1 }, start: 1536, track: 2, group: 0, ..originals[1].clone() };
        assert_eq!(s.project.clips[2], copy, "the copy keeps the trim and length");
        run(&mut s, "channel.step", json!({"channel": 0, "step": 8, "pattern": 1}));
        assert_eq!(s.project.patterns[0], pattern, "editing the copy leaves the shared pattern alone");
        assert_ne!(s.project.patterns[1].notes, pattern.notes);

        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        assert_eq!((&opened.project.clips, &opened.project.patterns[0]), (&s.project.clips, &pattern), "and so it opens again");
        std::fs::remove_dir_all(dir).unwrap();

        // One undo takes both the clip and the pattern.
        run(&mut s, "edit.undo", json!({})); // the step
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((&s.project.clips, s.project.patterns.len()), (&originals, 1));

        // A locked track does not take the copy: nothing is added.
        run(&mut s, "playlist.track", json!({"track": 2, "locked": true}));
        assert!(s.execute("playlist.duplicateUnique", &json!({"clip": 1, "start": 1536, "track": 2})).unwrap_err().to_string().contains("locked"));
        // Not even on the clip's own locked track, which holds only the shared pattern.
        run(&mut s, "playlist.track", json!({"track": 1, "locked": true}));
        assert!(s.execute("playlist.duplicateUnique", &json!({"clip": 1, "start": 1536})).is_err());
        assert_eq!((&s.project.clips, s.project.patterns.len()), (&originals, 1));
        s.edit().clips.push(Clip { source: ClipSource::Automation { index: 0 }, ..originals[0].clone() });
        for bad in [json!({"clip": 2}), json!({"clip": 9}), json!({}), json!({"clip": 0, "track": 999})] {
            assert!(s.execute("playlist.duplicateUnique", &bad).is_err(), "{bad}");
        }
        assert_eq!(s.project.patterns.len(), 1);
    }

    #[test]
    fn an_audio_clip_gets_its_own_channel_on_the_same_file() {
        use loopcraft_audio::{PlayMode, render_offline, ticks_to_secs};
        use loopcraft_audiofile::{WavFormat, encode_wav};
        use loopcraft_dsp::AudioBuffer;
        let dir = std::env::temp_dir().join(format!("loopcraft-unique-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("loop.wav");
        let path = dir.join("song.loopproj");
        let tone = (0..32000).map(|i| (i as f32 * 220.0 * std::f32::consts::TAU / 8000.0).sin() * 0.5).collect();
        std::fs::write(&wav, encode_wav(&AudioBuffer { sample_rate: 8000, channels: vec![tone] }, WavFormat::Pcm16)).unwrap();
        let mut s = Session::default();
        run(&mut s, "file.importSample", json!({"path": wav}));
        let ch = s.channel;
        let id = s.project.channels[ch].id;
        // The channel also plays a step: the copy must not play it a second time.
        run(&mut s, "channel.step", json!({"channel": ch, "step": 0}));
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 0, "start": 0, "len": 384}));
        run(&mut s, "playlist.addClip", json!({"audio": ch, "track": 1, "start": 384, "len": 384}));
        run(&mut s, "playlist.setClip", json!({"clip": 1, "start": 480, "len": 288, "offset": 96}));
        run(&mut s, "playlist.clipProps", json!({"clip": 1, "fade_in": 24, "fade_out": 48}));
        let placed = s.project.clips[1].clone();
        let channels = s.project.channels.len();

        assert_eq!(run(&mut s, "playlist.makeUnique", json!({"clip": 1}))["channel"], ch + 1);
        assert_eq!((s.project.channels.len(), s.channel), (channels + 1, ch + 1));
        let copy = s.project.channels[ch + 1].id;
        assert_ne!(copy, id);
        assert_eq!(s.project.clips[0].source, ClipSource::Audio { channel: id });
        assert_eq!(s.project.clips[1], Clip { source: ClipSource::Audio { channel: copy }, ..placed.clone() }, "start, trim and fades stay");
        assert!(s.project.patterns.iter().all(|p| !p.notes.contains_key(&copy)));
        run(&mut s, "channel.param", json!({"param": "pitch", "value": 12}));

        // Saved and opened again, only the copy is retuned, and both still play the same file.
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        assert_eq!(run(&mut opened, "file.open", json!({"path": path}))["warnings"], json!([]));
        assert_eq!(opened.project.clips, s.project.clips);
        for index in [ch, ch + 1] {
            assert_eq!(std::path::Path::new(&opened.project.channels[index].plugin.sample), wav);
        }
        let rendered = render_offline(opened.project.clone(), opened.bank(), 8000, PlayMode::Song, 0.0);
        for (clip, hz) in opened.project.clips.iter().zip([220.0, 440.0]) {
            // Count rising zero crossings for a quarter second beyond the attack and fade-in.
            let start = (ticks_to_secs(&opened.project, clip.start) * 8000.0) as usize + 2000;
            let cycles = rendered.channels[0][start..start + 2000].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
            let measured = cycles as f32 * 4.0;
            assert!((measured - hz).abs() <= 4.0, "expected {hz} Hz, heard {measured} Hz");
        }

        run(&mut s, "edit.undo", json!({})); // tuning
        run(&mut s, "edit.undo", json!({}));
        assert_eq!((s.project.channels.len(), &s.project.clips[1]), (channels, &placed), "one undo step");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_loop_region_is_session_state_that_survives_edits() {
        let mut s = Session::default();
        assert_eq!(s.inspect()["transport"]["loop"], Value::Null);
        assert_eq!(run(&mut s, "transport.loop", json!({"start": 384, "end": 768})), json!({"start": 384, "end": 768}));
        for bad in [json!({"start": 768, "end": 768}), json!({"start": 768, "end": 384}), json!({"start": 0}), json!({"end": 96}), json!({})] {
            assert!(s.execute("transport.loop", &bad).is_err(), "{bad}");
        }
        run(&mut s, "playlist.addClip", json!({"start": 0}));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.inspect()["transport"]["loop"], json!({"start": 384, "end": 768}));
        run(&mut s, "transport.clearLoop", json!({}));
        assert_eq!((s.loop_range, &s.inspect()["transport"]["loop"]), (None, &Value::Null));
        assert!(!s.can_undo(), "the loop is not a project edit");
        run(&mut s, "transport.clearLoop", json!({}));
    }

    #[test]
    fn the_ends_of_the_time_selection_are_marked_in_one_step() {
        const BAR: u32 = 384;
        let mut s = Session::default();
        run(&mut s, "file.openDemo", json!({}));
        run(&mut s, "arrangement.clone", json!({}));
        run(&mut s, "marker.add", json!({"tick": 4 * BAR, "name": "Middle"}));
        run(&mut s, "transport.loop", json!({"start": 0, "end": BAR}));
        let (before, looped) = (s.project.clone(), s.loop_range);
        let plain = |s: &Session| s.project.markers.iter().map(|m| (m.tick, m.kind)).collect::<Vec<_>>();
        let marked = [(2 * BAR, MarkerKind::Plain), (4 * BAR, MarkerKind::Plain), (6 * BAR, MarkerKind::Plain)];

        // Nothing selected, or a range that is not one, changes nothing.
        for bad in [json!({}), json!({"start": 5}), json!({"start": 9, "end": 9}), json!({"start": 9, "end": 3})] {
            assert!(matches!(s.execute("playlist.markTime", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert_eq!(s.project, before);

        // Bars 3 to 7, as the ruler counts.
        run(&mut s, "playlist.selectTime", json!({"start": 2 * BAR, "end": 6 * BAR}));
        assert_eq!(run(&mut s, "playlist.markTime", json!({})), json!({"start": 2 * BAR, "end": 6 * BAR}));
        assert_eq!(plain(&s), marked);
        assert_eq!((&s.project.clips, s.loop_range, s.view.arrange.time), (&before.clips, looped, Some((2 * BAR, 6 * BAR))));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project, before, "one step to undo");
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(plain(&s), marked);

        // Saved and opened again, the arrangement in front keeps them.
        let dir = std::env::temp_dir().join(format!("loopcraft-mark-time-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!((opened.project.arrangement, plain(&opened)), (1, marked.to_vec()));

        // Explicit ticks need no selection.
        run(&mut s, "playlist.selectTime", json!({}));
        run(&mut s, "playlist.markTime", json!({"start": 100, "end": 200}));
        assert_eq!(plain(&s)[..2], [(100, MarkerKind::Plain), (200, MarkerKind::Plain)]);
    }

    #[test]
    fn mark_time_rejects_a_selection_collapsed_by_paste() {
        let mut s = Session::default();
        run(&mut s, "playlist.selectTime", json!({"start": 0, "end": 384}));
        run(&mut s, "playlist.copyTime", json!({}));
        run(&mut s, "playlist.pasteTime", json!({"at": MAX_TICK}));
        assert_eq!(s.view.arrange.time, Some((MAX_TICK, MAX_TICK)));

        let before = s.project.clone();
        let undo = s.undo.len();
        assert!(matches!(s.execute("playlist.markTime", &json!({})), Err(Error::BadParam(_))));
        assert_eq!(s.project, before);
        assert_eq!(s.undo.len(), undo);
    }

    #[test]
    fn mark_time_requires_exact_ticks() {
        let mut s = Session::default();
        run(&mut s, "playlist.selectTime", json!({"start": 48, "end": 96}));
        let before = s.project.clone();
        for bad in
            [json!({"start": -1, "end": 384}), json!({"start": 0.5, "end": 384}), json!({"start": 0, "end": 384.5}), json!({"start": 0, "end": MAX_TICK + 1})]
        {
            assert!(matches!(s.execute("playlist.markTime", &bad), Err(Error::BadParam(_))), "{bad}");
            assert_eq!(s.project, before);
            assert!(!s.can_undo());
        }
        run(&mut s, "playlist.markTime", json!({"start": 0.0, "end": MAX_TICK}));
        assert_eq!(s.project.markers.iter().map(|m| m.tick).collect::<Vec<_>>(), [0, MAX_TICK]);
    }

    #[test]
    fn a_marker_set_or_added_onto_another_answers_with_itself() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "A"}));
        run(&mut s, "marker.add", json!({"tick": 768, "name": "B"}));
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 0, "tick": 768}))["marker"], 1);
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 1, "tick": 960}))["marker"], 1);
        assert_eq!(s.project.markers.iter().map(|m| (m.tick, m.name.as_str())).collect::<Vec<_>>(), [(768, "B"), (960, "A")]);
        assert_eq!(run(&mut s, "marker.add", json!({"tick": 768, "name": "C"}))["marker"], 1);
        assert_eq!(s.project.markers[1].name, "C");
    }

    #[test]
    fn a_drag_through_a_marker_leaves_the_jumps_to_it_alone() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "A"}));
        run(&mut s, "marker.add", json!({"tick": 768, "name": "B"}));
        run(&mut s, "marker.add", json!({"tick": 1536, "name": "to A", "kind": "jump", "to": 384}));
        run(&mut s, "marker.add", json!({"tick": 1920, "name": "to B", "kind": "jump", "to": 768}));
        let mut held = 0;
        for tick in [768, 960] {
            held = run(&mut s, "marker.set", json!({"marker": held, "tick": tick, "drag": "m"}))["marker"].as_u64().unwrap_or(9) as usize;
        }
        fn markers(s: &Session) -> Vec<(u32, &str, u32)> {
            s.project.markers.iter().map(|m| (m.tick, m.name.as_str(), m.to)).collect()
        }
        assert_eq!(held, 1);
        assert_eq!(markers(&s), [(768, "B", 0), (960, "A", 0), (1536, "to A", 960), (1920, "to B", 768)]);
        run(&mut s, "marker.set", json!({"marker": held, "tick": 384, "drag": "m"}));
        assert_eq!(markers(&s), [(384, "A", 0), (768, "B", 0), (1536, "to A", 384), (1920, "to B", 768)]);
    }

    #[test]
    fn jumps_stay_with_a_marker_still_on_their_tick() {
        fn targets(s: &Session) -> Vec<u32> {
            s.project.markers.iter().filter(|m| m.kind == MarkerKind::Jump).map(|m| m.to).collect()
        }
        // Moves of their own: once on B's tick, the jumps there are B's.
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "A"}));
        run(&mut s, "marker.add", json!({"tick": 768, "name": "B"}));
        run(&mut s, "marker.add", json!({"tick": 1920, "name": "to B", "kind": "jump", "to": 768}));
        let held = run(&mut s, "marker.set", json!({"marker": 0, "tick": 768}))["marker"].clone();
        run(&mut s, "marker.set", json!({"marker": held, "tick": 960}));
        assert_eq!(targets(&s), [768]);
        // A drag of a signature marker that moves a later one along.
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "Verse"}));
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3, "denominator": 4}));
        run(&mut s, "marker.signature", json!({"tick": 1344, "numerator": 4, "denominator": 4}));
        run(&mut s, "marker.add", json!({"tick": 3072, "name": "Back", "kind": "jump", "to": 384}));
        let mut held = 1;
        for tick in [384, 768] {
            held = run(&mut s, "marker.set", json!({"marker": held, "tick": tick, "drag": "sig"}))["marker"].as_u64().unwrap_or(9) as usize;
        }
        assert_eq!(targets(&s), [384]);
    }

    #[test]
    fn a_drag_keeps_hold_of_one_of_two_jumps_alike() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 768, "name": "Go", "kind": "jump", "to": 384}));
        run(&mut s, "marker.add", json!({"tick": 768, "name": "Go", "kind": "jump", "to": 576}));
        let mut held = 1;
        for tick in [672, 480] {
            held = run(&mut s, "marker.set", json!({"marker": held, "tick": tick, "drag": "go"}))["marker"].as_u64().unwrap_or(9) as usize;
        }
        assert_eq!(s.project.markers.iter().map(|m| (m.tick, m.to)).collect::<Vec<_>>(), [(480, 576), (768, 384)]);
    }

    #[test]
    fn a_jump_to_itself_follows_it_until_given_another_target() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "Self", "kind": "jump", "to": 384}));
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 768, "drag": "a"}));
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 960, "drag": "a"}));
        assert_eq!(s.project.markers[0].to, 960);
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 768, "to": 96, "drag": "b"}));
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 1152, "drag": "b"}));
        assert_eq!((s.project.markers[0].tick, s.project.markers[0].to), (1152, 96));
        // Back where the drag began its undo step ends, but not what it set.
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "Self", "kind": "jump", "to": 384}));
        let mut held = run(&mut s, "marker.set", json!({"marker": 0, "tick": 768, "to": 384, "drag": "c"}))["marker"].clone();
        for tick in [384, 960] {
            held = run(&mut s, "marker.set", json!({"marker": held, "tick": tick, "drag": "c"}))["marker"].clone();
        }
        assert_eq!((s.project.markers[0].tick, s.project.markers[0].to), (960, 384));
    }

    #[test]
    fn a_drag_key_moving_another_marker_starts_afresh() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 384, "name": "A"}));
        run(&mut s, "marker.add", json!({"tick": 768, "name": "B"}));
        run(&mut s, "marker.add", json!({"tick": 1920, "name": "to A", "kind": "jump", "to": 384}));
        run(&mut s, "marker.set", json!({"marker": 0, "tick": 576, "drag": "k"}));
        run(&mut s, "marker.set", json!({"marker": 1, "tick": 960, "drag": "k"}));
        assert_eq!(s.project.markers.iter().map(|m| (m.name.as_str(), m.tick, m.to)).collect::<Vec<_>>(), [("A", 576, 0), ("B", 960, 0), ("to A", 1920, 576)]);
    }

    #[test]
    fn a_marker_set_where_a_signature_settles_answers_with_itself() {
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 384, "numerator": 1, "denominator": 4}));
        run(&mut s, "marker.signature", json!({"tick": 2147483616}));
        let set = run(&mut s, "marker.set", json!({"marker": 0, "kind": "plain", "name": "Late", "tick": 2147483520}));
        let i = set["marker"].as_u64().unwrap_or(9) as usize;
        assert_eq!(s.project.markers[i].name, "Late");
        assert!(s.project.markers.iter().all(|m| m.tick == 2147483520), "{:?}", s.project.markers);
    }

    #[test]
    fn markers_sort_rename_and_guide_the_playhead() {
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 768}));
        assert_eq!(run(&mut s, "marker.add", json!({"tick": 384, "name": "Verse"}))["marker"], 0);
        run(&mut s, "marker.set", json!({"marker": 1, "name": "Chorus"}));
        assert_eq!(s.project.markers.iter().map(|m| (m.tick, m.name.as_str())).collect::<Vec<_>>(), [(384, "Verse"), (768, "Chorus")]);
        assert_eq!(run(&mut s, "transport.toMarker", json!({"delta": 1}))["tick"], 384.0);
        assert_eq!(run(&mut s, "transport.toMarker", json!({"delta": 1}))["tick"], 768.0);
        assert!(s.execute("transport.toMarker", &json!({"delta": 1})).is_err());
        assert_eq!(run(&mut s, "transport.toMarker", json!({"delta": -1}))["tick"], 384.0);
        assert_eq!(run(&mut s, "marker.next", json!({}))["tick"], 768.0);
        assert_eq!(run(&mut s, "marker.prev", json!({}))["tick"], 384.0);
        assert!(s.execute("marker.prev", &json!({})).is_err(), "none before the first");
        run(&mut s, "marker.remove", json!({"marker": 0}));
        assert!(s.execute("marker.remove", &json!({"marker": 5})).is_err());
        assert_eq!(s.project.markers.len(), 1);
    }

    #[test]
    fn signature_markers_lie_on_bar_lines_and_number_the_bars() {
        let mut s = Session::default();
        let signatures =
            |s: &Session| s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>();
        let bar_of = |s: &Session, tick: u32| s.project.bars().locate(tick).0 + 1;
        // 4/4, then 3/4 from bar 3, 7/8 from bar 5 and 4/4 again from bar 7.
        assert_eq!(
            run(&mut s, "marker.signature", json!({"bar": 3, "numerator": 3})),
            json!({"marker": 0, "tick": 768, "bar": 3, "numerator": 3, "denominator": 4})
        );
        assert_eq!(run(&mut s, "marker.signature", json!({"bar": 5, "name": "7/8"}))["tick"], 1344);
        assert_eq!(run(&mut s, "marker.signature", json!({"bar": 7, "numerator": 4, "denominator": 4}))["tick"], 2016);
        assert_eq!(signatures(&s), [(768, "3/4".to_string()), (1344, "7/8".into()), (2016, "4/4".into())]);
        assert_eq!([0, 767, 768, 1056, 1344, 1680, 2016, 2400].map(|tick| bar_of(&s, tick)), [1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(s.inspect()["project"]["markers"][1], json!({"tick": 1344, "name": "7/8", "kind": "signature", "numerator": 7, "denominator": 8}));
        // A tick off the bar line goes to the nearest one of the signature in force there; one already there is replaced.
        assert_eq!(
            run(&mut s, "marker.signature", json!({"tick": 1300, "numerator": 5, "denominator": 8})),
            json!({"marker": 1, "tick": 1344, "bar": 5, "numerator": 5, "denominator": 8})
        );
        // The bars after it are shorter now (240 ticks): the 4/4 at 2016 is off the bar line and moves on to the next.
        assert_eq!(signatures(&s), [(768, "3/4".to_string()), (1344, "5/8".into()), (2064, "4/4".into())]);
        // Edited through marker.set: another signature, another bar (moved by hand, it goes to the nearest bar line).
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 1, "name": "9/8"}))["marker"], 1);
        assert_eq!(signatures(&s)[1], (1344, "9/8".to_string()));
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 1, "numerator": 7}))["marker"], 1);
        assert_eq!(
            signatures(&s)[1..],
            [(1344, "7/8".to_string()), (2352, "4/4".into())],
            "which kept its tick while that was a bar line, and moved on when it was not"
        );
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 2, "tick": 2100}))["marker"], 2);
        assert_eq!(signatures(&s)[2], (2016, "4/4".to_string()));
        // Deleting one re-flows the later ones: 1344 is still a bar line of 3/4, 2016 is not one of 4/4 alone.
        run(&mut s, "marker.remove", json!({"marker": 1}));
        assert_eq!(signatures(&s), [(768, "3/4".to_string()), (2208, "4/4".into())], "five bars of 3/4 after 768");
        run(&mut s, "marker.remove", json!({"marker": 0}));
        assert_eq!(signatures(&s), [(2304, "4/4".to_string())]);
        // So does a change of the project's own signature. At the first bar a change is that signature, and no marker.
        run(&mut s, "pattern.timeSignature", json!({"name": "5/4"}));
        assert_eq!(signatures(&s), [(2400, "4/4".to_string())]);
        assert_eq!(run(&mut s, "marker.signature", json!({"bar": 1, "name": "6/8"}))["marker"], Value::Null);
        assert_eq!((s.project.beats_per_bar, s.project.beat_unit, signatures(&s)), (6, 8, vec![(2592, "4/4".to_string())]));
        // Any marker can become one, and back; what is no signature is refused and changes nothing.
        run(&mut s, "marker.add", json!({"tick": 300, "name": "Verse"}));
        run(&mut s, "marker.set", json!({"marker": 0, "kind": "signature", "numerator": 2, "denominator": 2}));
        assert_eq!(signatures(&s)[0], (288, "2/2".to_string()));
        run(&mut s, "marker.set", json!({"marker": 0, "kind": "plain", "name": "Verse"}));
        assert_eq!((signatures(&s).len(), s.project.markers[0].numerator), (1, 0));
        let kept = s.project.clone();
        for bad in [
            json!({"numerator": 0}),
            json!({"numerator": 33}),
            json!({"numerator": 3, "denominator": 3}),
            json!({"name": "waltz"}),
            json!({"numerator": 3, "denominator": 64}),
        ] {
            assert!(matches!(s.execute("marker.signature", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        assert_eq!((*s.project).clone().sanitise(), Vec::<String>::new());
        // A file with a change off the bar line is repaired on the way in.
        let mut damaged = Project { markers: vec![Marker::signature(100, 3, 4), Marker::signature(100, 9, 5)], ..Project::default() };
        assert_eq!((damaged.sanitise().len(), damaged.markers.as_slice()), (1, &[Marker { name: "9/5".into(), ..Marker::signature(384, 9, 4) }][..]));
    }

    #[test]
    fn a_signature_selection_rejects_colliding_changes_and_out_of_bounds_bars() {
        let mut s = Session::default();
        for (tick, name) in [(768, "3/4"), (2208, "1/4"), (2304, "7/8")] {
            run(&mut s, "marker.signature", json!({"tick": tick, "name": name}));
        }
        let original = s.project.clone();
        assert!(matches!(s.execute("playlist.timeSignature", &json!({"start": 1056, "end": 1920, "name": "4/4"})), Err(Error::BadParam(_))));
        assert_eq!(s.project, original);

        // A change at the selection's end is not swallowed by rounding the end on to a bar of 5/4,
        // replaced by rounding the start onto it, or moved by rounding the end back to a bar of 7/4.
        // Settling can also move a later change, or rounding the start back can replace an earlier one.
        for (at, signature, start, end, name) in [
            (384, "3/4", 0, 384, "5/4"),
            (384, "3/4", 288, 384, "5/4"),
            (768, "3/4", 0, 768, "7/4"),
            (1536, "7/8", 384, 1152, "3/4"),
            (384, "3/4", 400, 672, "4/4"),
        ] {
            let mut s = Session::default();
            run(&mut s, "marker.signature", json!({"tick": at, "name": signature}));
            let original = s.project.clone();
            let applied = s.execute("playlist.timeSignature", &json!({"start": start, "end": end, "name": name}));
            assert!(matches!(applied, Err(Error::BadParam(_))), "{start}–{end} in {name}");
            assert_eq!(s.project, original);
        }

        let mut s = Session::default();
        let original = s.project.clone();
        assert!(matches!(s.execute("playlist.timeSignature", &json!({"start": 2147483520, "end": MAX_TICK, "name": "3/4"})), Err(Error::BadParam(_))));
        assert_eq!(s.project, original);
    }

    #[test]
    fn a_signature_selection_from_the_start_stays_with_its_arrangement() {
        let mut s = Session::default();
        run(&mut s, "arrangement.add", json!({"name": "B"}));
        run(&mut s, "playlist.timeSignature", json!({"start": 0, "end": 1152, "name": "3/4"}));
        let bars = s.project.bars();
        assert_eq!([0, 288, 576, 864, 1152, 1536].map(|tick| bars.locate(tick).0), [0, 1, 2, 3, 4, 5], "four bars of 3/4, then 4/4");
        assert_eq!((bars.at(0).len, bars.at(1152).len, s.project.bar_ticks(), s.project.pattern_len(0)), (288, 384, 384, 384));
        let drag = |tick| json!({"marker": 0, "tick": tick, "drag": "opening"});
        assert!(matches!(s.execute("marker.set", &drag(384)), Err(Error::BadParam(_))));
        assert_eq!(s.project.markers[0].tick, 0);
        assert_eq!(run(&mut s, "marker.set", drag(0))["marker"], 0);
        assert_eq!((s.project.beats_per_bar, s.project.beat_unit), (4, 4));
        // The other arrangement, its pattern metre and its song all stay in 4/4; this one keeps its 3/4 opening.
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        assert_eq!((s.project.bars().at(0).len, s.project.markers.len()), (384, 0));
        run(&mut s, "arrangement.select", json!({"arrangement": 1}));
        assert_eq!(s.project.bars().at(0).len, 288);
        // Retyped, the opening stays this arrangement's own.
        run(&mut s, "marker.set", json!({"marker": 0, "name": "5/4"}));
        assert_eq!((s.project.bars().at(0).len, s.project.beats_per_bar), (480, 4));
        // A later change moved to the start is the project's own signature, as ever.
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3}));
        assert_eq!(run(&mut s, "marker.set", json!({"marker": 0, "tick": 0})), json!({"marker": null}));
        assert_eq!((s.project.beats_per_bar, s.project.markers.len()), (3, 0));
    }

    #[test]
    fn a_new_project_signature_settles_the_changes_of_every_arrangement() {
        // Each way of changing the project's own signature, made while another arrangement is
        // shown: the 7/8 change of arrangement B stays on a bar line, so the project saves as it
        // plays and opens again unrepaired.
        for (id, p) in [
            ("pattern.timeSignature", json!({"numerator": 5, "denominator": 4})),
            ("marker.signature", json!({"bar": 1, "numerator": 5, "denominator": 4})),
            ("options.project", json!({"beats_per_bar": 5})),
        ] {
            let mut s = Session::default();
            run(&mut s, "arrangement.add", json!({"name": "B"}));
            run(&mut s, "marker.signature", json!({"bar": 3, "numerator": 7, "denominator": 8}));
            run(&mut s, "arrangement.select", json!({"arrangement": 0}));
            run(&mut s, id, p);
            let mut reopened = (*s.project).clone();
            assert_eq!(reopened.sanitise(), Vec::<String>::new(), "{id}");
            assert!(reopened == *s.project, "{id}");
        }
    }

    #[test]
    fn a_signature_for_the_time_selection_gives_the_song_after_it_its_own_back() {
        let signatures =
            |s: &Session| s.project.markers.iter().filter(|m| m.kind == MarkerKind::Signature).map(|m| (m.tick, m.name.clone())).collect::<Vec<_>>();
        let bar_of = |s: &Session, tick: u32| s.project.bars().locate(tick).0 + 1;
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut s, "marker.add", json!({"tick": 1500, "name": "Drop"}));
        let original = s.project.clone();
        assert!(matches!(s.execute("playlist.timeSignature", &json!({"name": "4/4"})), Err(Error::BadParam(_))), "no time selected");
        // Three bars of 4/4 from 1056, then the 3/4 the song was in there.
        run(&mut s, "playlist.selectTime", json!({"start": 1056, "end": 2208}));
        assert_eq!(run(&mut s, "playlist.timeSignature", json!({"name": "4/4"})), json!({"start": 1056, "end": 2208, "numerator": 4, "denominator": 4}));
        let applied = [(768, "3/4".to_string()), (1056, "4/4".into()), (2208, "3/4".into())];
        assert_eq!(signatures(&s), applied);
        assert_eq!([768, 1056, 1440, 1824, 2208, 2496].map(|tick| bar_of(&s, tick)), [3, 4, 5, 6, 7, 8]);
        assert!(s.project.markers.iter().any(|m| (m.tick, m.name.as_str()) == (1500, "Drop")), "the other markers stay");
        // One step to undo; redone, it is saved and opens again as it was.
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(*s.project, *original);
        run(&mut s, "edit.redo", json!({}));
        assert_eq!(signatures(&s), applied);
        let dir = std::env::temp_dir().join(format!("loopcraft-signature-time-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("song.loopproj");
        run(&mut s, "file.saveAs", json!({"path": path}));
        let mut opened = Session::default();
        run(&mut opened, "file.open", json!({"path": path}));
        assert_eq!(signatures(&opened), applied);
        std::fs::remove_dir_all(&dir).ok();

        // The changes after the range keep their ticks, which are bar lines again once 3/4 is back.
        let mut later = Session::default();
        for (tick, name) in [(768, "3/4"), (2496, "1/4"), (2592, "7/8")] {
            run(&mut later, "marker.signature", json!({"tick": tick, "name": name}));
        }
        run(&mut later, "playlist.timeSignature", json!({"start": 1056, "end": 2208, "name": "4/4"}));
        assert_eq!(signatures(&later), [(768, "3/4".to_string()), (1056, "4/4".into()), (2208, "3/4".into()), (2496, "1/4".into()), (2592, "7/8".into())]);
        // What comes back is the signature the range began in, not a change inside it; one already at the end stays.
        let mut inside = Session::default();
        run(&mut inside, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut inside, "marker.signature", json!({"tick": 1632, "name": "7/8"}));
        run(&mut inside, "playlist.timeSignature", json!({"start": 1056, "end": 2208, "name": "4/4"}));
        assert_eq!(signatures(&inside), applied);
        let mut ending = Session::default();
        run(&mut ending, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut ending, "marker.signature", json!({"tick": 2208, "name": "5/4"}));
        run(&mut ending, "playlist.timeSignature", json!({"start": 1056, "end": 2208, "name": "4/4"}));
        assert_eq!(signatures(&ending), [(768, "3/4".to_string()), (1056, "4/4".into()), (2208, "5/4".into())]);

        // From the start of the song it opens this arrangement, not the patterns; a change inside the range goes.
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut s, "marker.signature", json!({"tick": 1344, "name": "7/8"}));
        run(&mut s, "playlist.timeSignature", json!({"start": 0, "end": 1344, "name": "2/4"}));
        assert_eq!(((s.project.beats_per_bar, s.project.beat_unit), signatures(&s)), ((4, 4), vec![(0, "2/4".to_string()), (1344, "7/8".into())]));
        // Its own signature there again, it opens in the project's once more.
        run(&mut s, "playlist.timeSignature", json!({"start": 0, "end": 384, "name": "4/4"}));
        assert_eq!(signatures(&s), [(384, "2/4".to_string()), (1344, "7/8".into())]);
        // The end rounds to the new signature's bar line, and a change after it stays, at the next bar line of the metre back.
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut s, "marker.signature", json!({"tick": 1920, "name": "1/8"}));
        assert_eq!(run(&mut s, "playlist.timeSignature", json!({"start": 1056, "end": 1968, "name": "4/4"}))["end"], 1824);
        assert_eq!(signatures(&s), [(768, "3/4".to_string()), (1056, "4/4".into()), (1824, "3/4".into()), (2112, "1/8".into())]);
        // Replacing a change at the start restores the signature from the bar before it.
        let mut on_change = Session::default();
        run(&mut on_change, "marker.signature", json!({"tick": 768, "name": "3/4"}));
        run(&mut on_change, "playlist.timeSignature", json!({"start": 768, "end": 1344, "name": "6/8"}));
        assert_eq!(signatures(&on_change), [(768, "6/8".to_string()), (1344, "4/4".into())]);
        // Ending on a change keeps it; shorter than a bar, the selection gets one.
        let mut s = Session::default();
        run(&mut s, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut s, "marker.signature", json!({"tick": 1344, "name": "7/8"}));
        run(&mut s, "playlist.timeSignature", json!({"start": 768, "end": 1344, "name": "6/8"}));
        assert_eq!(signatures(&s), [(768, "6/8".to_string()), (1344, "7/8".into())]);
        // Ending near a change, whose bar line it rounds to, leaves that change as it was.
        let mut near = Session::default();
        run(&mut near, "marker.signature", json!({"tick": 768, "numerator": 3}));
        run(&mut near, "marker.signature", json!({"tick": 1344, "name": "7/8"}));
        run(&mut near, "playlist.timeSignature", json!({"start": 768, "end": 1290, "name": "6/8"}));
        assert_eq!(signatures(&near), [(768, "6/8".to_string()), (1344, "7/8".into())]);
        assert_eq!(run(&mut s, "playlist.timeSignature", json!({"start": 1344, "end": 1350, "name": "5/4"}))["end"], 1824);
        assert_eq!(signatures(&s), [(768, "6/8".to_string()), (1344, "5/4".into()), (1824, "6/8".into())]);
        // Continuing the preceding signature adds nothing after the range; a bad one changes nothing.
        run(&mut s, "playlist.timeSignature", json!({"start": 1824, "end": 2304, "name": "5/4"}));
        assert_eq!(signatures(&s).len(), 3);
        let kept = s.project.clone();
        for bad in [
            json!({"start": 0, "end": 384, "numerator": 33}),
            json!({"start": 0, "end": 384, "name": "waltz"}),
            json!({"start": 384, "end": 0, "numerator": 3}),
            // No signature, or none of the right type, is no signature in force by default.
            json!({"start": 0, "end": 768}),
            json!({"start": 0, "end": 768, "name": 34}),
            json!({"start": 0, "end": 768, "numerator": "3"}),
            json!({"start": 0, "end": 768, "denominator": 8}),
            // A field given wrong is never the current denominator or a truncated number.
            json!({"start": 0, "end": 768, "numerator": 3, "denominator": "8"}),
            json!({"start": 0, "end": 768, "numerator": 3.5}),
            json!({"start": 0, "end": 768, "numerator": 3, "denominator": 8.5}),
            json!({"start": 0, "end": 768, "numerator": -3}),
        ] {
            assert!(matches!(s.execute("playlist.timeSignature", &bad), Err(Error::BadParam(_))), "{bad}");
        }
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
    }

    #[test]
    fn a_signature_marker_added_with_a_typed_name_takes_that_signature() {
        // What is typed for a signature marker is its signature, as marker.signature and marker.set read it.
        let mut s = Session::default();
        run(&mut s, "marker.add", json!({"tick": 768, "kind": "signature", "name": "5/4"}));
        assert_eq!(s.project.markers, [Marker::signature(768, 5, 4)]);
        let kept = s.project.clone();
        assert!(matches!(s.execute("marker.add", &json!({"tick": 1536, "kind": "signature", "name": "waltz"})), Err(Error::BadParam(_))));
        assert!(std::sync::Arc::ptr_eq(&kept, &s.project));
        // A marker of another kind keeps the name it is given.
        run(&mut s, "marker.add", json!({"tick": 1536, "name": "5/4"}));
        assert_eq!((s.project.markers[1].kind, s.project.markers[1].name.as_str()), (MarkerKind::Plain, "5/4"));
    }

    #[test]
    fn loop_and_end_markers_shape_song_playback() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"start": 0, "len": 3840}));
        run(&mut s, "transport.mode", json!({"mode": "song"}));
        let looped = |s: &Session| s.inspect()["transport"]["loop"].clone();
        let range = |start: u32, end: u32| json!({"start": start, "end": end});
        // A file from before markers had kinds loads them plain.
        assert_eq!(serde_json::from_str::<Marker>(r#"{"tick": 5, "name": "old"}"#).unwrap().kind, MarkerKind::Plain);

        // A loop marker sends playback back to the start of the song, or to the marker before it.
        run(&mut s, "marker.add", json!({"tick": 1536, "name": "Again", "kind": "loop"}));
        assert_eq!((looped(&s), s.loop_range), (range(0, 1536), None), "the region is the markers', not one the user set");
        run(&mut s, "marker.add", json!({"tick": 768, "name": "Verse"}));
        assert_eq!(looped(&s), range(768, 1536));
        // Two seconds from just before the marker are some 416 ticks at 130 BPM: past it, were it not for the loop.
        let pos = s.with_renderer(|r| {
            r.play();
            r.seek(1400.0);
            r.render(&mut vec![0.0; 2 * 2 * 48000]);
            r.pos_ticks()
        });
        assert!((768.0..1536.0).contains(&pos), "{pos}");
        // Past it the next loop marker counts; with none ahead the song plays through.
        run(&mut s, "transport.stop", json!({}));
        run(&mut s, "transport.seek", json!({"tick": 1600}));
        assert_eq!(looped(&s), Value::Null);
        run(&mut s, "marker.add", json!({"tick": 3072, "kind": "loop"}));
        assert_eq!(looped(&s), range(1536, 3072));
        // A marker made plain again loops nothing.
        run(&mut s, "marker.set", json!({"marker": 2, "kind": "plain"}));
        assert_eq!((looped(&s), s.project.markers[2].kind), (Value::Null, MarkerKind::Plain));

        // An end marker is where the song ends: playback wraps or stops there and an export is that long.
        assert_eq!(s.project.song_len(), 3840);
        run(&mut s, "marker.set", json!({"marker": 2, "kind": "end"}));
        assert_eq!((s.project.song_len(), s.inspect()["transport"]["song_ticks"].as_u64()), (3072, Some(3072)));
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(s.project.song_len(), 3840, "undo takes the end back");

        assert!(matches!(s.execute("marker.add", &json!({"kind": "bridge"})), Err(Error::BadParam(_))));
        assert!(matches!(s.execute("marker.set", &json!({"marker": 0, "kind": 7})), Err(Error::BadParam(_))));
    }

    #[test]
    fn rack_housekeeping() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "channel.moveDown", json!({"channel": 0}))["channel"], 1);
        assert_eq!(s.project.channels[1].name, "Kick");
        assert!(s.execute("channel.moveDown", &json!({"channel": 3})).is_err() && s.execute("channel.moveUp", &json!({"channel": 0})).is_err());
        run(&mut s, "channel.moveUp", json!({}));
        run(&mut s, "note.add", json!({"channel": 0, "start": 500, "key": 60}));
        assert_eq!(run(&mut s, "channel.fillSteps", json!({"channel": 0, "every": 4}))["steps"], 4);
        let starts: Vec<u32> = s.project.patterns[0].notes[&1].iter().map(|n| n.start).collect();
        assert_eq!(starts, [500, 0, 96, 192, 288], "notes beyond the first bar are kept");
        assert_eq!(run(&mut s, "channel.fillSteps", json!({"channel": 0, "every": 8, "offset": 2}))["steps"], 2);
        let extra = run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Harp"}))["channel"].as_u64().unwrap();
        assert_eq!(run(&mut s, "channel.routeToFree", json!({"channel": extra}))["insert"], 5);
        assert_eq!((s.project.mixer[5].name.as_str(), s.insert), ("Harp", 5));
    }

    #[test]
    fn a_free_mixer_track_is_one_nothing_plays_into() {
        let mut s = Session::default();
        // Four channels on tracks 1 to 4, which send to a reverb on 5 and a delay on 6.
        run(&mut s, "file.newFromTemplate", json!({"template": "synth-sketch"}));
        run(&mut s, "playlist.track", json!({"track": 0, "insert": 7}));
        run(&mut s, "arrangement.add", json!({}));
        run(&mut s, "playlist.track", json!({"track": 0, "insert": 8}));
        run(&mut s, "mixer.sidechain", json!({"insert": 4, "to": 9}));
        run(&mut s, "options.set", json!({"metronome_track": 10, "monitor_track": 11}));
        run(&mut s, "options.monitorInput", json!({"on": true}));
        let buses = s.project.mixer[5..12].to_vec();
        let extra = run(&mut s, "channel.add", json!({"kind": "pluck", "name": "Harp"}))["channel"].as_u64().unwrap();
        assert_eq!(run(&mut s, "channel.routeToFree", json!({"channel": extra}))["insert"], 12);
        assert_eq!((s.project.mixer[12].name.as_str(), &s.project.mixer[5..12]), ("Harp", &buses[..]), "the tracks in use keep their names");
    }

    #[test]
    fn selected_channels_route_to_one_track_or_a_run_of_tracks() {
        let mut s = Session::default();
        let inserts = |s: &Session| s.project.channels.iter().take(3).map(|c| c.insert).collect::<Vec<_>>();
        run(&mut s, "channel.selectMany", json!({"channels": [0, 1, 2], "channel": 0}));
        let before = inserts(&s);
        assert_eq!(run(&mut s, "channel.routeFrom", json!({"insert": 4}))["channels"], 3);
        assert_eq!(inserts(&s), [4, 5, 6]);
        run(&mut s, "edit.undo", json!({}));
        assert_eq!(inserts(&s), before, "one undo step");
        run(&mut s, "channel.set", json!({"insert": 7}));
        assert_eq!(inserts(&s), [7, 7, 7]);
        // A run that would pass the last track, or start on the master, changes nothing.
        let last = s.project.mixer.len() - 1;
        let project = s.project.clone();
        for insert in [last, 0] {
            assert!(matches!(s.execute("channel.routeFrom", &json!({"insert": insert})), Err(Error::BadParam(_))));
        }
        assert!(s.execute("channel.routeFrom", &json!({"channels": [0, 99], "insert": 1})).is_err());
        assert_eq!(s.project, project);
        // The run fits exactly up to the last track.
        run(&mut s, "channel.routeFrom", json!({"channels": [2, 0], "insert": last - 1}));
        assert_eq!(inserts(&s), [last - 1, 7, last]);
    }

    #[test]
    fn sorting_the_rack_reorders_rows_and_nothing_else() {
        use loopcraft_audio::{Offline, PlayMode};
        let mut s = Session::default();
        for (i, (name, insert)) in [("Kick", 3), ("hats", 1), ("Bass", 2), ("Kick", 1)].into_iter().enumerate() {
            run(&mut s, "channel.set", json!({"channel": i, "name": name, "insert": insert}));
            run(&mut s, "note.add", json!({"channel": i, "start": i * 96, "key": 60 + i}));
        }
        run(&mut s, "channel.select", json!({"channel": 0}));
        let ids = channel_ids(&s);
        let project = s.project.clone();
        let render = |s: &Session, insert| Offline::span_output(s.project.clone(), s.bank(), 22050, PlayMode::Pattern(0), None, 0.2, insert).run().0;
        let stems = [1, 2, 3].map(|insert| (insert, render(&s, insert)));
        let check_stems = |s: &Session| {
            for (insert, expected) in &stems {
                assert!(expected.peak() > 0.01, "insert {insert} must carry a note");
                let actual = render(s, *insert);
                assert!(actual.channels == expected.channels, "audio changed on insert {insert}");
            }
        };
        let rows = |s: &Session| s.project.channels.iter().map(|c| (c.name.clone(), c.insert)).collect::<Vec<_>>();
        let row = |name: &str, insert| (name.to_string(), insert);

        let undo = s.undo.len();
        assert_eq!(run(&mut s, "channel.sort", json!({"by": "name"}))["channel"], 3, "the focused channel stays focused");
        assert_eq!(rows(&s), [row("Bass", 2), row("hats", 1), row("Kick", 1), row("Kick", 3)], "alphabetical, then by mixer track");
        check_stems(&s);
        assert_eq!(s.undo.len(), undo + 1, "one step");
        let named = channel_ids(&s);
        run(&mut s, "channel.sort", json!({"by": "insert"}));
        assert_eq!(rows(&s), [row("hats", 1), row("Kick", 1), row("Bass", 2), row("Kick", 3)], "a tie keeps its order");
        check_stems(&s);
        assert_eq!(s.channel, 3);

        // Each channel keeps its instrument, notes and mixer track, so the pattern sounds the same.
        for id in ids {
            let (was, now) = (project.channels.iter().find(|c| c.id == id), s.project.channels.iter().find(|c| c.id == id));
            assert_eq!(was, now);
            assert_eq!(project.patterns[0].notes.get(&id), s.project.patterns[0].notes.get(&id));
        }

        run(&mut s, "edit.undo", json!({}));
        assert_eq!(channel_ids(&s), named, "one undo brings the alphabetical order back");
        for bad in [json!({}), json!({"by": "colour"})] {
            assert!(matches!(s.execute("channel.sort", &bad), Err(Error::BadParam(_))), "{bad}");
        }
    }

    #[test]
    fn tapping_sets_the_tempo_and_project_settings_clamp() {
        let mut s = Session::default();
        assert_eq!(run(&mut s, "view.tempoTapper", json!({"seconds": 10.0}))["taps"], 1);
        for t in [10.5, 11.0, 11.5] {
            run(&mut s, "view.tempoTapper", json!({"seconds": t}));
        }
        assert_eq!(s.project.tempo, 120.0);
        assert_eq!(run(&mut s, "view.tempoTapper", json!({"seconds": 30.0}))["taps"], 1, "a long pause starts a new run");
        assert_eq!(s.project.tempo, 120.0);
        assert!(s.execute("view.tempoTapper", &json!({})).is_err());
        let out = run(&mut s, "options.project", json!({"title": "Night Drive", "beats_per_bar": 99}));
        assert_eq!((out["title"].as_str(), out["beats_per_bar"].as_u64()), (Some("Night Drive"), Some(32)));
        assert_eq!(run(&mut s, "options.project", json!({"name": "Typed in the prompt"}))["title"], "Typed in the prompt");
        run(&mut s, "options.project", json!({"beats_per_bar": 3}));
        assert_eq!(s.project.bar_ticks(), 288);
    }

    #[test]
    fn unused_channels_are_found() {
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 1, "step": 0}));
        assert_eq!(run(&mut s, "channel.selectUnused", json!({}))["channels"], json!([0, 2, 3]));
        assert_eq!(s.channel, 0);
        // They are the rack's selection: one delete leaves the channel in use.
        run(&mut s, "channel.remove", json!({}));
        assert_eq!(s.project.channels.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(), ["Clap"]);
    }

    #[test]
    fn a_channel_layered_under_one_with_notes_is_not_unused() {
        let mut s = Session::default();
        // The kick plays the clap, which plays the hat; the snare plays a channel, but nothing plays the snare.
        let spare = run(&mut s, "channel.add", json!({"kind": "sampler"}))["channel"].clone();
        for (channel, child) in [(0, json!(1)), (1, json!(2)), (3, spare.clone())] {
            run(&mut s, "channel.layer", json!({"channel": channel, "children": [child]}));
        }
        run(&mut s, "channel.step", json!({"channel": 0, "step": 0}));
        let kept = s.project.channels[..3].to_vec();
        assert_eq!(run(&mut s, "channel.selectUnused", json!({}))["channels"], json!([3, spare]));
        run(&mut s, "channel.remove", json!({}));
        assert_eq!(s.project.channels, kept, "the delete leaves what the kick plays");
    }

    /// The group id of each track, from the first.
    fn groups(s: &Session) -> Vec<u32> {
        s.project.tracks.iter().map(|t| t.group).collect()
    }

    #[test]
    fn tracks_are_grouped_and_their_groups_stay_one_run_as_tracks_come_go_and_move() {
        let mut s = Session::default();
        s.edit().tracks.truncate(6);
        assert_eq!(run(&mut s, "playlist.groupTracks", json!({"from": 3, "to": 1, "name": "Drums"}))["group"], 1);
        assert_eq!(groups(&s), [0, 1, 1, 1, 0, 0]);
        assert_eq!((s.project.track_groups[0].name.as_str(), s.project.track_groups[0].color), ("Drums", s.project.tracks[1].color));
        run(&mut s, "edit.undo", json!({}));
        assert!(s.project.track_groups.is_empty() && groups(&s).iter().all(|g| *g == 0), "one undo step");
        run(&mut s, "edit.redo", json!({}));

        // Inserted inside the run, a track joins it; at its edge, it does not.
        run(&mut s, "playlist.insertTrack", json!({"track": 2}));
        run(&mut s, "playlist.insertTrack", json!({"track": 1}));
        assert_eq!(groups(&s), [0, 0, 1, 1, 1, 1, 0, 0]);
        // Moved out, a track leaves; moved inside, it joins; moved within, it stays.
        run(&mut s, "playlist.moveTrack", json!({"track": 2, "to": 7}));
        assert_eq!(groups(&s), [0, 0, 1, 1, 1, 0, 0, 0]);
        run(&mut s, "playlist.moveTrack", json!({"track": 0, "to": 3}));
        assert_eq!(groups(&s), [0, 1, 1, 1, 1, 0, 0, 0]);
        run(&mut s, "playlist.moveTrack", json!({"track": 1, "to": 4}));
        assert_eq!(groups(&s), [0, 1, 1, 1, 1, 0, 0, 0]);

        // A second group cut out of the middle of the first leaves it the part above.
        assert_eq!(run(&mut s, "playlist.groupTracks", json!({"from": 3, "to": 3}))["group"], 2);
        assert_eq!(groups(&s), [0, 1, 1, 2, 0, 0, 0, 0]);
        // The track below joins a group next to it; one apart from it cannot.
        run(&mut s, "playlist.groupTracks", json!({"from": 4, "to": 5, "group": 2}));
        assert_eq!(groups(&s), [0, 1, 1, 2, 2, 2, 0, 0]);
        assert!(s.execute("playlist.groupTracks", &json!({"from": 7, "to": 7, "group": 1})).is_err());
        for bad in [json!({"from": 0}), json!({"from": 0, "to": 99}), json!({"from": 0, "to": 1, "group": 9})] {
            assert!(s.execute("playlist.groupTracks", &bad).is_err(), "{bad}");
        }

        run(&mut s, "playlist.trackGroup", json!({"group": 2, "name": "Keys", "folded": true, "muted": true, "color": "#102030"}));
        let keys = &s.project.track_groups[1];
        assert_eq!((keys.name.as_str(), keys.folded, keys.muted, keys.color), ("Keys", true, true, [0x10, 0x20, 0x30]));
        assert!(!s.project.track_audible(4) && s.project.track_audible(1) && s.project.track_audible(99));
        assert!(s.execute("playlist.trackGroup", &json!({"group": 7, "muted": true})).is_err());

        // A group goes with its last track, and ungrouping leaves its tracks where they are.
        for _ in 0..2 {
            run(&mut s, "playlist.deleteTrack", json!({"track": 1}));
        }
        assert_eq!((groups(&s), s.project.track_groups.len()), (vec![0, 2, 2, 2, 0, 0], 1));
        run(&mut s, "playlist.ungroupTracks", json!({"group": 2}));
        assert!(s.project.track_groups.is_empty() && groups(&s).iter().all(|g| *g == 0));

        // A new group never takes an id one has, whatever ids the file brought.
        s.edit().track_groups.push(TrackGroup { id: u32::MAX, ..TrackGroup::default() });
        s.edit().tracks[0].group = u32::MAX;
        let id = run(&mut s, "playlist.groupTracks", json!({"from": 2, "to": 3}))["group"].as_u64().unwrap() as u32;
        assert!(id != u32::MAX && s.project.track_groups.len() == 2 && groups(&s)[..4] == [u32::MAX, 0, id, id]);
    }

    #[test]
    fn a_track_soloed_in_a_muted_group_is_heard() {
        let mut s = Session::default();
        run(&mut s, "playlist.groupTracks", json!({"from": 1, "to": 2}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "muted": true}));
        assert_eq!(run(&mut s, "playlist.soloTrack", json!({"track": 2}))["solo"], true);
        let audible = |s: &Session| (0..s.project.tracks.len()).filter(|t| s.project.track_audible(*t)).collect::<Vec<_>>();
        assert_eq!(audible(&s), [2]);
        assert!(s.project.track_groups[0].muted, "the group keeps its mute through the solo");
        assert_eq!(run(&mut s, "playlist.soloTrack", json!({"track": 2}))["solo"], false, "again brings the others back");
        let outside: Vec<usize> = (0..s.project.tracks.len()).filter(|t| ![1, 2].contains(t)).collect();
        assert_eq!(audible(&s), outside, "and the group is muted again");

        // A solo that a track unmuted by hand has ended no longer plays through the group's mute.
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "muted": false}));
        run(&mut s, "playlist.soloTrack", json!({"track": 2}));
        run(&mut s, "playlist.track", json!({"track": 0, "muted": false}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "muted": true}));
        assert_eq!(audible(&s), [0]);
        // Nor does it come back when that track is muted again.
        run(&mut s, "playlist.track", json!({"track": 0, "muted": true}));
        assert_eq!(audible(&s), Vec::<usize>::new());
    }

    #[test]
    fn resetting_empty_tracks_keeps_them_in_their_group_through_a_save() {
        let mut s = Session::default();
        run(&mut s, "playlist.addClip", json!({"track": 1, "start": 0}));
        run(&mut s, "playlist.addClip", json!({"track": 3, "start": 0}));
        run(&mut s, "playlist.groupTracks", json!({"from": 1, "to": 3}));
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "muted": true}));
        run(&mut s, "playlist.track", json!({"track": 2, "name": "Gap"}));
        run(&mut s, "playlist.resetEmptyTracks", json!({}));
        assert_eq!((s.project.tracks[2].name.as_str(), s.project.tracks[2].group), ("", 1), "reset, and still in the group");
        // As a saved file opens again: one group, the tracks with clips both in it and muted with it.
        let mut opened: Project = serde_json::from_str(&serde_json::to_string(&*s.project).unwrap()).unwrap();
        opened.sanitise();
        let groups: Vec<u32> = opened.tracks.iter().take(5).map(|t| t.group).collect();
        assert_eq!((opened.track_groups.len(), groups), (1, vec![0, 1, 1, 1, 0]));
        assert!(!opened.track_audible(1) && !opened.track_audible(3));
    }

    #[test]
    fn a_muted_group_silences_its_tracks_and_each_arrangement_keeps_its_own_groups() {
        let mut s = Session::default();
        run(&mut s, "channel.step", json!({"channel": 0, "step": 0}));
        run(&mut s, "playlist.addClip", json!({"track": 2, "start": 0}));
        run(&mut s, "playlist.groupTracks", json!({"from": 1, "to": 2}));
        let peak = |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), 22050, loopcraft_audio::PlayMode::Song, 0.2).peak();
        assert!(peak(&s) > 0.1);
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "folded": true}));
        assert!(peak(&s) > 0.1, "a folded group still plays");
        run(&mut s, "playlist.trackGroup", json!({"group": 1, "muted": true}));
        assert_eq!(peak(&s), 0.0);

        run(&mut s, "arrangement.clone", json!({}));
        assert_eq!(s.project.track_groups.len(), 1, "a copy takes the groups along");
        run(&mut s, "playlist.ungroupTracks", json!({"group": 1}));
        run(&mut s, "arrangement.select", json!({"arrangement": 0}));
        assert_eq!((s.project.track_groups.len(), s.project.tracks[2].group), (1, 1), "the first keeps its own");
        assert_eq!(peak(&s), 0.0);
        let saved = serde_json::to_value(&*s.project).unwrap();
        assert!(saved["arrangements"][1].get("track_groups").is_none() && saved["track_groups"].as_array().is_some_and(|g| g.len() == 1));
    }
}
