//! Turning what plays into audio that can be arranged: rendering a pattern to a file and placing
//! it as an audio clip. Also project templates and the project's own notes.

use std::path::{Path, PathBuf};

use loopcraft_audio::PlayMode;
use loopcraft_audiofile::{WavFormat, encode_wav};
use loopcraft_project::{Clip, ClipSource, Insert, Pattern, Project};
use serde_json::{Value, json};

use crate::commands::{Command, cmd, fits_track, flag, index, missing, no_history, num, text, tick};
use crate::jobs::{self, RenderJob, Source};
use crate::package::{Range, RenderOptions};
use crate::userfolder::UserFolder;
use crate::{Access, Error, PROJECT_EXTENSION, Result, Roots, Session, autosave};

/// The pattern a render dialog was opened for, even if the user moves it or selects another.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize)]
pub struct RenderDialog {
    pattern_id: u64,
    pub replace: bool,
}

impl RenderDialog {
    pub fn selected(s: &mut Session, replace: bool) -> Option<Self> {
        crate::patterns::identify_appended(s);
        Some(Self { pattern_id: *s.pattern_ids.get(s.pattern)?, replace })
    }

    pub fn pattern(self, s: &Session) -> Option<usize> {
        s.pattern_ids.iter().position(|&id| id == self.pattern_id)
    }
}

pub const COMMANDS: &[Command] = &[
    no_history(cmd("pattern.setRenderMasterFx", "Set pattern render master effects", "", "", "master_fx", |s, p| {
        let on = flag(p, "master_fx")?.ok_or_else(|| Error::BadParam("'master_fx' is required".into()))?;
        s.view.composer.bypass_master = !on;
        Ok(json!({"master_fx": on}))
    })),
    cmd(
        "pattern.quickRender",
        "Quick render as audio clip",
        "Patterns/Quick render as audio clip",
        "",
        "pattern?, tick? (where the clip goes; 0), master_fx? (the last choice), background?",
        |s, p| render(s, p, "pattern.quickRender", false),
    ),
    cmd(
        "pattern.render",
        "Render as audio clip",
        "Patterns/Render as audio clip",
        "Ctrl+Alt+C",
        "pattern?, tick?, sample_rate?, tail? (seconds), master_fx? (false leaves the master track's effects out; the last choice, which is kept), background? (true answers at once with {job}: see job.list)",
        |s, p| render(s, p, "pattern.render", false),
    ),
    cmd(
        "pattern.renderAndReplace",
        "Render and replace",
        "Patterns/Render and replace",
        "Ctrl+Alt+R",
        "pattern?, sample_rate?, tail?, master_fx? (as pattern.render), background?",
        |s, p| render(s, p, "pattern.renderAndReplace", true),
    ),
    cmd(
        "playlist.consolidate",
        "Consolidate clips to audio",
        "",
        "",
        "clips (indexes) or track, start, end (ticks: the track's clips in that time); effects? (false leaves the mixer tracks' effects out of the audio), tail? (seconds rendered on past the last clip while something rings, 0–60; 0), sample_rate?, background?",
        consolidate,
    ),
    cmd(
        "playlist.freezeTrack",
        "Freeze track",
        "",
        "",
        "track; tail? (seconds, as playlist.consolidate), sample_rate?, background? (its clips are rendered through their channels and effects to one audio clip and stay, muted, behind it)",
        freeze,
    ),
    cmd("playlist.unfreezeTrack", "Unfreeze track", "", "", "track (its original clips sound again in this arrangement)", unfreeze),
    cmd(
        "mixer.renderTracks",
        "Render to audio file",
        "",
        "Shift+Alt+R",
        "inserts? (mixer track indexes; the selected tracks), place? (true puts each file as an audio clip at the song's start on the first empty playlist track, played to the master; default true), background?",
        render_tracks,
    ),
    cmd("options.projectInfo", "Project info", "", "", "author?, genre?, comments?", project_info),
    cmd(
        "file.saveAsTemplate",
        "Save as template…",
        "File/Save as template…",
        "",
        "name, replace? (true replaces a template of yours with that name; without it that name is refused)",
        save_template,
    ),
    cmd("file.exportData", "Project data files…", "File/Export/Project data files…", "", "path (folder the project's samples are copied into)", export_data),
    cmd("tools.purgeAudioClips", "Purge unused audio clips", "Tools/Purge unused audio clips", "", "", purge_audio),
    cmd("help.diagnostics", "Diagnostics", "Help/Diagnostics", "", "", diagnostics),
    cmd("view.closePlugins", "Close all plugin windows", "View/Close all plugin windows", "Alt+F12", "", |s, _| {
        crate::views::ask(s, crate::views::Arrange::ClosePlugins)
    }),
    cmd("view.arrange", "Dock all windows", "View/Dock all windows", "Ctrl+Shift+H", "", |s, _| {
        // Every window back in its place on the desk, the tool windows closed. What the editors
        // are set to (the snap, the piano roll's switches) is no window: it stays.
        let (browser, theme, snap, layout) = (s.view.browser, s.view.theme, s.view.snap, s.view.layout);
        let piano = crate::pianoroll::State { dialog: None, ..s.view.piano.clone() };
        let arrange = crate::arrange::State { snap: s.view.arrange.snap, ..Default::default() };
        let composer = crate::composer::State { bypass_master: s.view.composer.bypass_master, ..Default::default() };
        s.view = crate::View { browser, theme, snap, piano, arrange, layout, composer, ..crate::View::default() };
        if layout == crate::views::Layout::Windows {
            // As windows, the rack floats over the others and the mixer is closed until opened.
            (s.view.floating, s.view.mixer) = (crate::views::Floating::WINDOWS, false);
        }
        Ok(json!({"dock_all": true}))
    }),
    no_history(cmd("file.templates", "List templates", "", "", "", |s, _| Ok(json!(crate::templates::names(s.grants()))))),
];

/// Runs another registered command inside this one, so both land in one undo step.
pub(crate) fn sub(s: &mut Session, id: &str, p: &Value) -> Result<Value> {
    let command = crate::COMMANDS.iter().find(|c| c.id == id).ok_or_else(|| Error::UnknownCommand(id.to_string()))?;
    (command.run)(s, p)
}

pub(crate) fn safe_name(name: &str) -> String {
    let cleaned: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).take(60).collect();
    if cleaned.trim().is_empty() { "Untitled".into() } else { cleaned.trim().to_string() }
}

/// Renders one pattern through the whole mix (so effects are in it, the master's unless
/// `master_fx` is off: that choice is kept for the next render) but for the master's level, pan
/// and stereo settings, which the audio plays through again, writes it as a WAV and places it as
/// an audio clip. With `replace`, every playlist clip of the pattern becomes a clip of the
/// audio instead. `id` is the command this runs as: a render in the background runs it again to
/// place the audio.
fn render(s: &mut Session, p: &Value, id: &'static str, replace: bool) -> Result<Value> {
    if !(p.is_object() || p.is_null()) {
        return Err(Error::BadParam("the parameters must be an object".into()));
    }
    // Placing a completed job must preserve any choice made since it began.
    let choice = flag(p, "master_fx")?.filter(|_| p.get("job").is_none());
    let master_fx = choice.unwrap_or(!s.view.composer.bypass_master);
    let result = render_pattern(s, p, id, replace, master_fx)?;
    if let Some(on) = choice {
        s.view.composer.bypass_master = !on;
    }
    Ok(result)
}

fn render_pattern(s: &mut Session, p: &Value, id: &'static str, replace: bool, master_fx: bool) -> Result<Value> {
    let pattern = index(p, "pattern", s.pattern)?;
    // History and pattern moves carry the identity. The snapshot checks for edits.
    let rendered: Option<Pattern> = match p.get("rendered").filter(|_| p.get("job").is_some()) {
        Some(was) => Some(serde_json::from_value(was.clone()).map_err(|e| Error::BadParam(format!("'rendered': {e}")))?),
        None => None,
    };
    let target = if replace && rendered.is_some() {
        p["pattern_id"].as_u64().and_then(|id| s.pattern_ids.iter().position(|&candidate| candidate == id))
    } else {
        Some(pattern)
    };
    let target_changed = rendered.as_ref().is_some_and(|was| target.and_then(|i| s.project.patterns.get(i)) != Some(was));
    let pattern = target.unwrap_or(pattern);
    let name = match &rendered {
        Some(was) => was.name.clone(),
        None => s.project.patterns.get(pattern).ok_or_else(|| missing("pattern", pattern))?.name.clone(),
    };
    // A job is placed for the pattern it rendered, whichever is selected when it ends.
    let mut params = p.clone();
    params["pattern"] = json!(pattern);
    if replace {
        params["pattern_id"] = json!(s.pattern_ids.get(pattern));
    }
    params["rendered"] = json!(s.project.patterns.get(pattern));
    let mut made = jobs::run(s, &params, format!("Render {name}"), Some(id), |s| {
        let sample_rate = rate(p);
        let tail = num(p, "tail").unwrap_or(2.0).clamp(0.0, 60.0) as f32;
        let seconds = loopcraft_audio::ticks_to_secs(&s.project, s.project.pattern_len(pattern));
        crate::package::check_length(s, seconds, sample_rate)?;
        // Before the work: it is checked again where the file is written.
        s.output_dir()?;
        let mut project = (*s.project).clone();
        // Only the render's copy: the audio plays through the master track again.
        if let Some(master) = project.mixer.first_mut() {
            level(master);
            if !master_fx {
                master.effects.clear();
            }
        }
        RenderJob::audio(s, Source { project, bank: s.bank(), sample_rate, mode: PlayMode::Pattern(pattern), span: None, tail, seconds })
    })?;
    let Some(audio) = made.audio.pop() else { return Ok(made.value) };
    if audio.peak() < 1e-5 {
        return Err(Error::BadParam(format!("pattern '{name}' is silent: there is nothing to render")));
    }
    if replace && target_changed {
        let (path, _) = s.keep_wav(&audio, |n| format!("{} {n}.wav", safe_name(&name)))?;
        let warning = format!("The pattern changed while it was rendered: the playlist is left as it is, and the audio is kept in {path}");
        return Ok(json!({"path": path, "replaced": 0, "warning": warning}));
    }
    let dir = s.output_dir()?;
    let io = |at: &Path, e: std::io::Error| Error::Io(format!("{}: {e}", at.display()));
    std::fs::create_dir_all(&dir).map_err(|e| io(&dir, e))?;
    let stem = safe_name(&name);
    let file = (1..10_000)
        .map(|n| dir.join(if n == 1 { format!("{stem}.wav") } else { format!("{stem} {n}.wav") }))
        .find(|f| crate::recording::is_free(f))
        .ok_or_else(|| Error::Io(format!("{}: no free file name", dir.display())))?;
    let path = file.to_str().ok_or_else(|| Error::Io(format!("{}: the path is not valid Unicode", file.display())))?.to_string();
    let wav = encode_wav(&audio, WavFormat::Pcm24);
    // (The file is written last, with these bytes.)
    s.add_written_sample(&path, audio, Vec::new(), crate::bytes_print(&wav));

    // (Rendered audio has its mixer tracks in it: a track's link would play it through one again.)
    let placed = sub(s, "record.import", &json!({"path": path, "tick": tick(p, "tick").unwrap_or(0), "insert": null}))?;
    if let Some(channel) = placed["channel"].as_u64().and_then(|i| s.edit().channels.get_mut(i as usize)) {
        // The audio has the levels of the channels it was rendered from in it.
        (channel.volume, channel.pan) = (1.0, 0.0);
    }
    let mut replaced = 0;
    if replace {
        let channel = placed["channel"]
            .as_u64()
            .and_then(|i| s.project.channels.get(i as usize))
            .map(|c| c.id)
            .ok_or_else(|| Error::Io("the rendered channel went missing".into()))?;
        let extra = placed["clip"].as_u64().map(|i| i as usize);
        let (was, audio) = (ClipSource::Pattern { index: pattern }, ClipSource::Audio { channel });
        // The clips become audio where they lie, which a track locked to the pattern does not take.
        for clip in s.project.clips.iter().filter(|c| c.source == was) {
            fits_track(&s.project, clip.track, &audio)?;
        }
        let project = s.edit();
        for clip in &mut project.clips {
            if clip.source == was {
                clip.source = audio.clone();
                replaced += 1;
            }
        }
        // The clips that were the pattern now play the audio; the one placed for it is surplus.
        if replaced > 0
            && let Some(extra) = extra.filter(|i| *i < project.clips.len())
        {
            project.clips.remove(extra);
        }
    }
    // Written last: a render that is turned away leaves no file behind.
    std::fs::write(&file, wav).map_err(|e| io(&file, e))?;
    Ok(json!({"path": path, "channel": placed["channel"], "replaced": replaced}))
}

fn rate(p: &Value) -> u32 {
    num(p, "sample_rate").unwrap_or(44100.0).clamp(8000.0, 384_000.0) as u32
}

/// Whether a clip makes sound of its own (an automation clip plays on under a bounce as it does in the song).
fn sounds(clip: &Clip) -> bool {
    !matches!(clip.source, ClipSource::Automation { .. })
}

/// Has a mixer track pass its sound on as it comes, but for its effects: in a render's copy of
/// the project, for a track the audio plays through again.
fn level(insert: &mut Insert) {
    (insert.volume, insert.pan, insert.width, insert.swap, insert.invert) = (1.0, 0.0, 1.0, false, false);
}

/// The clips a bounce works on: those it was started with, when this places what a job rendered.
fn expected(p: &Value) -> Result<Option<Vec<Clip>>> {
    p.get("expect").map(|expect| serde_json::from_value(expect.clone()).map_err(|e| Error::BadParam(format!("'expect': {e}")))).transpose()
}

fn tail(p: &Value) -> f32 {
    num(p, "tail").unwrap_or(0.0).clamp(0.0, 60.0) as f32
}

/// Renders `chosen` clips of the playlist alone, from the first's start to the last's end and on
/// for `tail(p)` seconds at most while something rings: through their channels and the mixer, but
/// for the master track's effects and settings (the audio plays through them again), and with
/// `effects` off but for every mixer track's. As command `id`, which a render in the background
/// runs again to place the audio.
fn bounce(s: &mut Session, p: &Value, id: &'static str, label: String, chosen: &[Clip], effects: bool) -> Result<jobs::Output> {
    let span = chosen.iter().map(|c| c.start).min().zip(chosen.iter().map(Clip::end).max());
    let (start, end) = span.ok_or_else(|| Error::BadParam("there are no pattern or audio clips there to render".into()))?;
    let mut params = p.clone();
    params["expect"] = json!(chosen);
    jobs::run(s, &params, label, Some(id), |s| {
        let sample_rate = rate(p);
        let seconds = loopcraft_audio::song_secs(&s.project, f64::from(end)) - loopcraft_audio::song_secs(&s.project, f64::from(start));
        crate::package::check_length(s, seconds + f64::from(tail(p)), sample_rate)?;
        s.output_dir()?;
        let mut project = (*s.project).clone();
        // Only the chosen clips sound; automation plays on as it does in the song.
        project.clips.retain(|clip| !sounds(clip) || chosen.contains(clip));
        for (i, insert) in project.mixer.iter_mut().enumerate() {
            if i == 0 || !effects {
                insert.effects.clear();
                level(insert);
            }
        }
        RenderJob::audio(s, Source { project, bank: s.bank(), sample_rate, mode: PlayMode::Song, span: Some(Some((start, end))), tail: tail(p), seconds })
    })
}

/// Keeps bounced `audio` as a file (`name`) and puts an audio clip of it at `start` on `track`,
/// as long as the span it was rendered of and what rang on after it. Returns what `record.import` does.
fn place(s: &mut Session, p: &Value, audio: loopcraft_dsp::AudioBuffer, name: &str, track: usize, (start, end): (u32, u32)) -> Result<Value> {
    let (path, print) = s.keep_wav(&audio, |n| format!("{name} {n}.wav"))?;
    let seconds = audio.frames() as f64 / f64::from(audio.sample_rate.max(1));
    let body = loopcraft_audio::song_secs(&s.project, f64::from(end)) - loopcraft_audio::song_secs(&s.project, f64::from(start));
    // (With no tail asked for, the clip is the span to the tick.)
    let rang = if tail(p) > 0.0 { ((seconds - body) / loopcraft_audio::ticks_to_secs(&s.project, 1)).ceil().max(0.0) as u32 } else { 0 };
    s.add_written_sample(&path, audio, Vec::new(), print);
    let placed = sub(s, "record.import", &json!({"path": path, "tick": start, "track": track, "insert": null}))?;
    if let Some(clip) = placed["clip"].as_u64().and_then(|i| s.edit().clips.get_mut(i as usize)) {
        clip.len = (end - start).saturating_add(rang).clamp(1, loopcraft_project::MAX_TICK);
    }
    Ok(placed)
}

/// Where each of `chosen` is in the playlist now; `None` when one is no longer what and where it was.
fn places(s: &Session, chosen: &[Clip]) -> Option<Vec<usize>> {
    let mut places = chosen.iter().map(|clip| s.project.clips.iter().position(|now| now == clip)).collect::<Option<Vec<usize>>>()?;
    places.sort_unstable();
    places.dedup();
    Some(places)
}

/// Bounce in place: renders clips of the playlist ([`bounce`]) to a file in the recordings folder
/// and puts one audio clip in their place, as one undo step. With `effects` off the audio is
/// routed to the track its clips played through, so that track's effects still apply.
///
/// In the background the clips are replaced when the render is done. Were they moved, changed or
/// removed in the meantime, the audio is kept and the playlist left as it is.
fn consolidate(s: &mut Session, p: &Value) -> Result<Value> {
    let chosen: Vec<Clip> = match expected(p)? {
        Some(expect) => expect,
        None if p.get("clips").is_some() => {
            crate::arrange::clip_list(s, p)?.into_iter().filter_map(|i| s.project.clips.get(i)).filter(|c| sounds(c)).cloned().collect()
        }
        None => {
            let (track, span) = (index(p, "track", 0)?, tick(p, "start").zip(tick(p, "end")).filter(|(start, end)| end > start));
            let (start, end) = span.ok_or_else(|| Error::BadParam("give 'clips', or 'track' with 'start' and 'end' (ticks)".into()))?;
            s.project.clips.iter().filter(|c| c.track == track && c.start < end && c.end() > start && sounds(c)).cloned().collect()
        }
    };
    let span = chosen.iter().map(|c| c.start).min().zip(chosen.iter().map(Clip::end).max());
    let span = span.ok_or_else(|| Error::BadParam("there are no pattern or audio clips there to consolidate".into()))?;
    // A frozen track's audio stands for the clips hidden behind it: replacing either would lose the other.
    if let Some(frozen) = chosen.iter().find(|c| c.audio.frozen != 0) {
        return Err(Error::BadParam(format!("track {} is frozen: unfreeze it before consolidating its clips", frozen.track + 1)));
    }
    let track = chosen.iter().map(|c| c.track).min().unwrap_or(0);
    let effects = flag(p, "effects")?.unwrap_or(true);
    let label = format!("Consolidate {} clip{}", chosen.len(), if chosen.len() == 1 { "" } else { "s" });
    let mut made = bounce(s, p, "playlist.consolidate", label, &chosen, effects)?;
    let Some(audio) = made.audio.pop() else { return Ok(made.value) };
    if audio.peak() < 1e-5 {
        return Err(Error::BadParam("the clips are silent: there is nothing to consolidate".into()));
    }
    let Some(places) = places(s, &chosen) else {
        let (path, _) = s.keep_wav(&audio, |n| format!("Consolidated {n}.wav"))?;
        let warning = format!("The clips changed while they were rendered: the playlist is left as it is, and the audio is kept in {path}");
        return Ok(json!({"path": path, "replaced": 0, "warning": warning}));
    };
    fits_track(&s.project, track, &ClipSource::Audio { channel: u32::MAX })?;
    // Dry audio goes back through the mixer track its clips played through, when that is one track.
    let channels = |clip: &Clip| match &clip.source {
        ClipSource::Pattern { index } => s.project.patterns.get(*index).map_or(Vec::new(), |pattern| pattern.notes.keys().copied().collect()),
        ClipSource::Audio { channel } => vec![*channel],
        ClipSource::Automation { .. } => Vec::new(),
    };
    let mut inserts: Vec<usize> = chosen.iter().flat_map(channels).filter_map(|id| s.project.channels.iter().find(|c| c.id == id)).map(|c| c.insert).collect();
    inserts.sort_unstable();
    inserts.dedup();
    let route = inserts.first().copied().filter(|_| !effects && inserts.len() == 1);
    let placed = place(s, p, audio, "Consolidated", track, span)?;
    let project = s.edit();
    if let Some(channel) = placed["channel"].as_u64().and_then(|i| project.channels.get_mut(i as usize)) {
        // The audio has the levels of the channels it was rendered from in it.
        (channel.volume, channel.pan) = (1.0, 0.0);
        if let Some(insert) = route {
            channel.insert = insert;
        }
    }
    // The new clip is the last one, so the places of the old ones still hold.
    let mut place = 0;
    project.clips.retain(|_| {
        place += 1;
        !places.contains(&(place - 1))
    });
    Ok(json!({"path": placed["path"], "channel": placed["channel"], "clip": project.clips.len().saturating_sub(1), "track": track, "replaced": places.len()}))
}

/// Freezes a playlist track: renders its clips as a bounce does, through their channels and the
/// mixer tracks' effects, and plays that audio in their place. The clips stay in the project,
/// muted and tagged with the id of the channel that plays the audio ([`Clip::frozen_original`]),
/// so that [`unfreeze`] has them back as they were whatever became of the undo history.
fn freeze(s: &mut Session, p: &Value) -> Result<Value> {
    let track = crate::arrange::track_at(s, p)?;
    let on_track = |c: &&Clip| c.track == track && sounds(c) && !c.muted && c.audio.frozen == 0;
    let chosen = match expected(p)? {
        Some(expect) => expect,
        None => s.project.clips.iter().filter(on_track).cloned().collect(),
    };
    let span = chosen.iter().map(|c| c.start).min().zip(chosen.iter().map(Clip::end).max());
    let span = span.ok_or_else(|| Error::BadParam(format!("track {} has no sounding clips to freeze (or is frozen already)", track + 1)))?;
    let mut made = bounce(s, p, "playlist.freezeTrack", format!("Freeze track {}", track + 1), &chosen, true)?;
    let Some(audio) = made.audio.pop() else { return Ok(made.value) };
    if audio.peak() < 1e-5 {
        return Err(Error::BadParam(format!("track {} is silent: there is nothing to freeze", track + 1)));
    }
    let Some(places) = places(s, &chosen) else {
        return Err(Error::BadParam(format!("the clips of track {} changed while they were rendered: it is left as it is; freeze it again", track + 1)));
    };
    fits_track(&s.project, track, &ClipSource::Audio { channel: u32::MAX })?;
    let placed = place(s, p, audio, "Frozen", track, span)?;
    let project = s.edit();
    let channel =
        placed["channel"].as_u64().and_then(|i| project.channels.get_mut(i as usize)).ok_or_else(|| Error::Io("the frozen channel went missing".into()))?;
    // The audio has the levels of what it was rendered from in it.
    (channel.volume, channel.pan) = (1.0, 0.0);
    let id = channel.id;
    for (at, clip) in project.clips.iter_mut().enumerate() {
        if places.contains(&at) {
            (clip.muted, clip.audio.frozen) = (true, id);
        }
    }
    if let Some(clip) = project.clips.last_mut() {
        clip.audio.frozen = id;
    }
    Ok(json!({"path": placed["path"], "channel": placed["channel"], "clip": project.clips.len().saturating_sub(1), "track": track, "frozen": places.len()}))
}

/// Replaces the frozen render with its originals in this arrangement. Other arrangements
/// can share its audio channel, and the file stays in the recordings folder.
fn unfreeze(s: &mut Session, p: &Value) -> Result<Value> {
    let track = crate::arrange::track_at(s, p)?;
    let mut ids: Vec<u32> = s.project.clips.iter().filter(|c| c.track == track && c.audio.frozen != 0).map(|c| c.audio.frozen).collect();
    ids.sort_unstable();
    ids.dedup();
    if ids.is_empty() {
        return Err(Error::BadParam(format!("track {} is not frozen", track + 1)));
    }
    let mut restored = 0;
    let project = s.edit();
    project.clips.retain_mut(|clip| {
        if !ids.contains(&clip.audio.frozen) {
            return true;
        }
        if !clip.frozen_original() {
            return false;
        }
        (clip.muted, clip.audio.frozen) = (false, 0);
        restored += 1;
        true
    });
    ids.retain(|&id| !project.all_clips().any(|c| c.audio.frozen == id || c.source == ClipSource::Audio { channel: id }));
    if !ids.is_empty() {
        crate::commands::remove_channels(s, &ids);
    }
    Ok(json!({"track": track, "restored": restored}))
}

/// Renders the song through each chosen mixer track's own output (what its file in a Mixer-tracks
/// stem export holds) to `<track name>.wav` in the recordings folder, never over an earlier file.
/// With `place` each file becomes an audio clip at the song's start on the first empty playlist
/// track, at unity level straight to the master: one undo step, which leaves the files.
fn render_tracks(s: &mut Session, p: &Value) -> Result<Value> {
    if !(p.is_object() || p.is_null()) {
        return Err(Error::BadParam("the parameters must be an object".into()));
    }
    let place = flag(p, "place")?.unwrap_or(true);
    let made = jobs::run(s, p, "Render mixer tracks".into(), Some("mixer.renderTracks"), |s| {
        let mut inserts = match p.get("inserts").filter(|v| !v.is_null()) {
            None => s.inserts(),
            Some(list) => list
                .as_array()
                .and_then(|list| list.iter().map(crate::commands::whole).collect::<Option<Vec<_>>>())
                .ok_or_else(|| Error::BadParam("'inserts' must be a list of mixer track indexes".into()))?,
        };
        inserts.sort_unstable();
        inserts.dedup();
        if let Some(&i) = inserts.iter().find(|i| **i >= s.project.mixer.len()) {
            return Err(missing("mixer track", i));
        }
        if inserts.is_empty() {
            return Err(Error::BadParam("'inserts' names no mixer track to render".into()));
        }
        let o = RenderOptions { mode: Range::Song, ..RenderOptions::default() };
        let seconds = o.seconds(s)?;
        let retained = if place { inserts.len() } else { 1 };
        crate::package::check_length(s, (seconds + f64::from(o.tail)) * retained as f64, o.sample_rate)?;
        let dir = s.output_dir()?;
        let parts = inserts
            .into_iter()
            .map(|insert| {
                let name = safe_name(&crate::package::insert_name(&s.project, insert));
                let file = dir.join(format!("{name}.wav")).to_string_lossy().into_owned();
                jobs::Part { insert: Some(insert), file, ..Default::default() }
            })
            .collect();
        let source =
            Source { project: (*s.project).clone(), bank: s.bank(), sample_rate: o.sample_rate, mode: PlayMode::Song, span: Some(None), tail: o.tail, seconds };
        RenderJob::recordings(s, source, o, parts, dir.to_string_lossy().into_owned(), place)
    })?;
    let Some(recordings) = made.recordings else { return Ok(made.value) };
    let tracks: Vec<_> = s
        .project
        .tracks
        .iter()
        .enumerate()
        .filter(|(i, track)| !track.locked && !s.project.clips.iter().any(|clip| clip.track == *i))
        .map(|(i, _)| i)
        .take(made.audio.len())
        .collect();
    if tracks.len() != made.audio.len() {
        return Err(Error::BadParam("not enough empty unlocked playlist tracks to place the rendered files".into()));
    }
    let files: Vec<_> = recordings.files().cloned().collect();
    let mut placed = Vec::new();
    let prints = made.prints.into_iter().chain(std::iter::repeat(None));
    for (((path, audio), track), print) in files.iter().zip(made.audio).zip(tracks).zip(prints) {
        s.add_written_sample(path, audio, Vec::new(), print);
        let clip = sub(s, "record.import", &json!({"path": path, "track": track, "tick": 0, "insert": 0}))?;
        if let Some(channel) = clip["channel"].as_u64().and_then(|i| s.edit().channels.get_mut(i as usize)) {
            (channel.volume, channel.pan) = (1.0, 0.0);
        }
        placed.push(json!({"channel": clip["channel"], "clip": clip["clip"], "track": clip["track"]}));
    }
    recordings.keep();
    Ok(json!({"files": files, "placed": placed, "warnings": made.value["warnings"]}))
}

/// Copies every sample the project uses into `path`, for handing the project to someone else
/// by hand. Two different files with one name get a number.
fn export_data(s: &mut Session, p: &Value) -> Result<Value> {
    let dir = PathBuf::from(crate::commands::path_of(p)?);
    s.may_write(&dir)?;
    std::fs::create_dir_all(&dir).map_err(|e| Error::Io(format!("{}: {e}", dir.display())))?;
    let (mut copied, mut missing_files) = (Vec::new(), Vec::new());
    let mut sources: Vec<&str> = s.project.plugins().flat_map(|plugin| plugin.files()).map(String::as_str).collect();
    sources.sort_unstable();
    sources.dedup();
    for source in sources {
        match copy_into(s, source, &dir) {
            Some(copy) => copied.push(copy.to_string_lossy().into_owned()),
            None => missing_files.push(source.to_string()),
        }
    }
    Ok(json!({"copied": copied, "missing": missing_files}))
}

/// Copies the project's file `source` into `dir`. One that may not be read is written as it was
/// loaded, as what is on the disk now may be something else.
fn copy_into(s: &Session, source: &str, dir: &Path) -> Option<PathBuf> {
    s.may_export(source).ok()?;
    let path = Path::new(source);
    if s.may_read(source).is_err() {
        let wav = crate::package::loaded_wav(s, source)?.ok()?;
        let target = free_place(dir, path.with_extension("wav").file_name()?.to_str()?)?;
        return std::fs::write(&target, wav).ok().map(|()| target);
    }
    let target = free_place(dir, path.file_name().and_then(|n| n.to_str()).unwrap_or("sample.wav"))?;
    // (Only a file is copied: a device of that name would never end.)
    path.is_file().then(|| std::fs::copy(path, &target).ok()).flatten().map(|_| target)
}

/// Where a file `name` can be written in `dir`, with a number where there is one of that name.
fn free_place(dir: &Path, name: &str) -> Option<PathBuf> {
    (1..1000).map(|n| if n == 1 { dir.join(name) } else { dir.join(format!("{n}_{name}")) }).find(|t| crate::recording::is_free(t))
}

/// Removes sampler channels that nothing plays: no notes in any pattern, their own or those of a
/// channel they are layered under, and no audio clip.
fn purge_audio(s: &mut Session, _: &Value) -> Result<Value> {
    let project = &s.project;
    let played = crate::chansettings::played(project);
    let unused: Vec<u32> = project
        .channels
        .iter()
        .filter(|c| c.plugin.kind == loopcraft_project::PluginKind::Sampler)
        .filter(|c| !played.contains(&c.id))
        .filter(|c| !project.all_clips().any(|clip| clip.source == ClipSource::Audio { channel: c.id }))
        .map(|c| c.id)
        .collect();
    crate::commands::remove_channels(s, &unused);
    Ok(json!({"removed": unused.len()}))
}

fn diagnostics(s: &mut Session, _: &Value) -> Result<Value> {
    let (sample_rate, voices, playing) = s.with_renderer(|r| (r.sample_rate(), r.voice_count(), r.playing));
    let project = &s.project;
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "audio": {"sample_rate": sample_rate, "voices": voices, "playing": playing},
        "project": {"channels": project.channels.len(), "patterns": project.patterns.len(), "clips": project.clips.len(), "notes": project.patterns.iter().flat_map(|p| p.notes.values()).map(Vec::len).sum::<usize>(), "effects": project.mixer.iter().map(|m| m.effects.len()).sum::<usize>()},
        "commands": crate::COMMANDS.len(),
        "data_folder": autosave::data_dir().map(|d| d.to_string_lossy().into_owned()),
    }))
}

fn project_info(s: &mut Session, p: &Value) -> Result<Value> {
    let info = &mut s.edit().info;
    for (key, field, limit) in [("author", &mut info.author, 120), ("genre", &mut info.genre, 60), ("comments", &mut info.comments, 4000)] {
        if let Some(value) = text(p, key) {
            *field = value.chars().take(limit).collect();
        }
    }
    Ok(json!(&s.project.info))
}

fn templates_dir() -> Option<PathBuf> {
    Some(autosave::data_dir()?.join("templates"))
}

/// The folder of the user's templates (none without a user data folder), where the `grants` let it be read.
fn template_folder(grants: Option<&Roots>) -> Result<Option<UserFolder<'_>>> {
    templates_dir().map(|dir| UserFolder::open(dir, grants)).transpose()
}

/// The names of the user's templates that the `grants` let be read (none where their folder cannot be).
pub fn templates(grants: Option<&Roots>) -> Vec<String> {
    let Ok(Some(folder)) = template_folder(grants) else { return Vec::new() };
    let mut names = listed_templates(&folder);
    names.retain(|name| folder.lets(&folder.file(name, PROJECT_EXTENSION)));
    names
}

/// Every template in `folder`, by name; none where it cannot be listed.
fn listed_templates(folder: &UserFolder) -> Vec<String> {
    folder.names(PROJECT_EXTENSION).unwrap_or_default()
}

/// The user template whose file is named exactly `stem` (one of [`templates`]), unlike
/// [`template`], which cleans the name first as saving does. An error where the `grants` keep from it.
pub fn own_template(stem: &str, grants: Option<&Roots>) -> Result<Option<Project>> {
    let Some(folder) = template_folder(grants)? else { return Ok(None) };
    // Only a name the folder lists: no other path is read.
    let listed = listed_templates(&folder).into_iter().find(|name| name == stem);
    listed.map_or(Ok(None), |name| read_template(&folder.file(&name, PROJECT_EXTENSION), grants))
}

fn read_template(file: &Path, grants: Option<&Roots>) -> Result<Option<Project>> {
    crate::granted(grants, file, Access::Read)?;
    Ok(crate::read_file(file).ok().and_then(|bytes| Project::from_json(&bytes).ok()))
}

/// A user template by name, if there is one: the file the file system opens for the name
/// ([`opened_in`]). A listed one that is only alike in case or accent form is not opened, so a
/// name a starter has (`Mixing`) opens the starter beside a template of the user's `mixing` on a
/// folder that tells them apart; saving under it still asks ([`template_taken`]). An error where
/// the `grants` keep from it.
pub fn template(name: &str, grants: Option<&Roots>) -> Result<Option<Project>> {
    let Some(folder) = template_folder(grants)? else { return Ok(None) };
    let file = opened_in(&Disk(&folder), name).map(|file| folder.path().join(file));
    file.map_or(Ok(None), |file| read_template(&file, grants))
}

/// The file name (without extension) a template saved as `name` gets: [`safe_name`] of its
/// composed form, so an accent a folder spells decomposed (HFS+) stays a letter.
fn template_name(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    safe_name(&name.nfc().collect::<String>())
}

/// The user's template that saving under `name` would replace, as its file
/// is spelled: the entry the file system opens for the name, listed or not (`Mixing.LOOPPROJ`,
/// say), and only where there is none a listed one that differs in case or accent form.
pub fn template_taken(name: &str, grants: Option<&Roots>) -> Option<String> {
    template_file_taken(name, grants).ok()?.map(|file| stem(&file))
}

/// [`template_taken`] with its extension as the folder spells it (`Mixing.LOOPPROJ`): the file
/// itself, which `Mixing.loopproj` is not. An error where the `grants` keep from their folder.
pub fn template_file_taken(name: &str, grants: Option<&Roots>) -> Result<Option<String>> {
    Ok(template_folder(grants)?.and_then(|folder| taken_in(&Disk(&folder), &listed_templates(&folder), name)))
}

/// [`template_file_taken`] for `typed` in `folder`, with `own` the templates listed. The order a
/// name is looked for in, so a name that selected a file before still selects it:
/// 1. the entry spelled exactly as typed (where saving could have made that name: the same as
///    [`template_name`] once composed), so `Å` and `Å`, or a composed and a decomposed `Café`,
///    each find their own;
/// 2. the file the file system opens for the name earlier versions saved it as ([`safe_name`] of
///    the name as typed: `Cafe_` for a decomposed `Café`);
/// 3. the file it opens for the name saving makes now ([`template_name`]);
/// 4. only where there is none, a listed template that is the same once accents are composed (in
///    the case typed first) or case is folded. Opening a template stops before this one.
fn taken_in(folder: &impl Folder, own: &[String], typed: &str) -> Option<String> {
    let name = template_name(typed);
    let listed = || own.iter().find(|own| composed(own) == name).or_else(|| own.iter().find(|own| folded(own) == folded(&name)));
    opened_in(folder, typed).or_else(|| listed().map(|own| format!("{own}.{PROJECT_EXTENSION}")))
}

/// The template file the file system itself opens in `folder` for the name `typed`, as the folder
/// spells it: [`taken_in`] without the listed ones that are only alike.
fn opened_in(folder: &impl Folder, typed: &str) -> Option<String> {
    let file = |stem: &str| format!("{stem}.{PROJECT_EXTENSION}");
    let exact = (composed(typed) == template_name(typed)).then(|| file(typed)).filter(|exact| folder.opens(exact).as_ref() == Some(exact));
    exact.or_else(|| [safe_name(typed), template_name(typed)].iter().find_map(|stem| folder.opens(&file(stem))))
}

/// What the template lookup asks of a folder, so a test can stand in for a file system this
/// machine does not have.
trait Folder {
    /// The entry the file system opens for `file`, as the folder spells it, if there is one.
    fn opens(&self, file: &str) -> Option<String>;
}

/// The folder on disk.
struct Disk<'a>(&'a UserFolder<'a>);

impl Folder for Disk<'_> {
    fn opens(&self, file: &str) -> Option<String> {
        let path = self.0.path().join(file);
        // The entry itself: a link that leads nowhere still holds the name.
        std::fs::symlink_metadata(&path).ok()?;
        // A folder that cannot be listed: the path itself.
        let Ok(entries) = self.0.entries() else { return Some(file.to_string()) };
        let names: Vec<String> = entries.flatten().filter_map(|entry| entry.file_name()?.to_str().map(str::to_string)).collect();
        let entry = names.iter().find(|own| *own == file).or_else(|| names.iter().find(|own| is_entry(&path, &self.0.path().join(own))));
        Some(entry.cloned().unwrap_or_else(|| file.to_string()))
    }
}

/// Whether `entry` is the directory entry `path` names: the same entry, not one a link leads to
/// (a link `Mixing` to a `Backup` is not `Backup`).
#[cfg(unix)]
fn is_entry(path: &Path, entry: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let id = |p: &Path| std::fs::symlink_metadata(p).map(|m| (m.dev(), m.ino())).ok();
    id(path).is_some_and(|named| id(entry) == Some(named))
}

/// Whether `entry` is the directory entry `path` names, compared by name as NTFS does (ignoring
/// case only), never through a link to where it leads.
#[cfg(not(unix))]
fn is_entry(path: &Path, entry: &Path) -> bool {
    path.file_name().and_then(|n| n.to_str()).zip(entry.file_name().and_then(|n| n.to_str())).is_some_and(|(a, b)| same_ignoring_case(a, b))
}

/// Whether `a` and `b` are one name to a folder that ignores case as NTFS does: letter for letter
/// in capitals, accent forms kept apart.
#[cfg(any(not(unix), test))]
fn same_ignoring_case(a: &str, b: &str) -> bool {
    let upper = |c: char| {
        let mut up = c.to_uppercase();
        match (up.next(), up.next()) {
            (Some(one), None) => one,
            _ => c,
        }
    };
    a.chars().map(upper).eq(b.chars().map(upper))
}

/// `name` with its accents composed (NFC).
fn composed(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect()
}

/// `name` as a folder that ignores case and normalises Unicode compares it (HFS+ keeps `é` as
/// `e` and a combining accent).
fn folded(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect::<String>().to_lowercase().nfc().collect()
}

/// `file` without its extension.
fn stem(file: &str) -> String {
    file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_string()
}

fn save_template(s: &mut Session, p: &Value) -> Result<Value> {
    let typed = text(p, "name").filter(|n| !n.trim().is_empty()).ok_or_else(|| Error::BadParam("'name' is required".into()))?;
    let name = template_name(typed);
    let replace = flag(p, "replace")?.unwrap_or(false);
    let dir = templates_dir().ok_or_else(|| Error::Io("no user data folder to keep templates in".into()))?;
    s.may_write(&dir)?;
    let folder = UserFolder::open(dir.clone(), s.grants())?;
    let own = match folder.names(PROJECT_EXTENSION) {
        // Not known which names are in use: only what may be replaced is written.
        Err(e) if !replace => return Err(Error::Io(format!("cannot tell whether you already have a template called '{name}': {e}"))),
        own => own.unwrap_or_default(),
    };
    let taken = taken_in(&Disk(&folder), &own, typed);
    // The one replaced keeps its file, and its spelling (its extension's too).
    let replaced = taken.is_some();
    let file_name = taken.unwrap_or_else(|| format!("{name}.{PROJECT_EXTENSION}"));
    let name = stem(&file_name);
    let file = dir.join(&file_name);
    // Never written through, replacing or not: a link (live or leading nowhere) would put the
    // template somewhere else.
    if std::fs::symlink_metadata(&file).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(Error::BadParam(format!("the template '{name}' is a link ({}): it was not saved; remove the link or choose another name", file.display())));
    }
    let refused = |own: &str| Error::BadParam(format!("you already have a template called '{own}': pass \"replace\": true to replace it"));
    if replaced && !replace {
        return Err(refused(&name));
    }
    let to = s.destination(file)?;
    to.make_folder()?;
    // What the plugins' own editors changed since they loaded, as Save keeps it, in a copy: the
    // open project is not edited (no undo step, no unsaved work).
    let mut project = (*s.project).clone();
    let (_, too_large) = s.with_renderer(|r| r.hosts()).store_or_name(&mut project);
    let bytes = serde_json::to_vec_pretty(&project).map_err(|e| Error::Io(e.to_string()))?;
    if replace {
        to.write(&bytes)?;
    } else {
        // Not asked to replace: it never writes over a file, not even one that came just now.
        to.write_new(&bytes).map_err(|e| if e.kind() == std::io::ErrorKind::AlreadyExists { refused(&name) } else { to.failed(e) })?;
    }
    let warnings = crate::hosting::too_large_warnings(&project, &too_large, "template");
    Ok(crate::with_warnings(json!({"template": name, "replaced": replaced}), warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn saved_session(name: &str) -> (Session, PathBuf) {
        let dir = std::env::temp_dir().join(format!("loopcraft-bounce-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        (Session { path: Some(dir.join("song.loopproj").to_str().unwrap().to_string()), ..Session::default() }, dir)
    }

    #[test]
    fn a_pattern_renders_to_an_audio_clip_and_can_replace_its_clips() {
        let (mut s, dir) = saved_session("render");
        assert!(s.execute("pattern.quickRender", &json!({})).is_err(), "a silent pattern is not rendered");
        for step in [0, 4, 8, 12] {
            s.execute("channel.step", &json!({"channel": 0, "step": step})).unwrap();
        }
        s.execute("playlist.addClip", &json!({"start": 0})).unwrap();
        s.execute("playlist.addClip", &json!({"start": 384})).unwrap();
        let undo_before = s.history().0.len();

        let out = s.execute("pattern.quickRender", &json!({"tick": 768, "sample_rate": 8000, "tail": 0.1})).unwrap();
        assert!(out["path"].as_str().unwrap().ends_with("Pattern 1.wav"));
        assert_eq!(s.project.clips.len(), 3);
        assert_eq!(s.project.clips[2].start, 768);
        assert_eq!(s.history().0.len(), undo_before + 1, "one undo step for channel and clip together");

        // A track locked to the pattern does not take the audio in its place; nothing is written.
        s.execute("playlist.track", &json!({"track": 0, "locked": true})).unwrap();
        let refused = s.execute("pattern.renderAndReplace", &json!({"sample_rate": 8000, "tail": 0.1})).unwrap_err();
        assert!(refused.to_string().contains("locked to its content") && s.project.clips.len() == 3, "{refused}");
        s.execute("playlist.track", &json!({"track": 0, "locked": false})).unwrap();

        let out = s.execute("pattern.renderAndReplace", &json!({"sample_rate": 8000, "tail": 0.1})).unwrap();
        assert_eq!(out["replaced"], 2);
        assert!(out["path"].as_str().unwrap().ends_with("Pattern 1 2.wav"), "an earlier render is never overwritten");
        assert!(s.project.clips.iter().all(|c| matches!(c.source, ClipSource::Audio { .. })));
        assert_eq!(s.project.clips.len(), 3);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project.clips.iter().filter(|c| c.source == ClipSource::Pattern { index: 0 }).count(), 2);
        assert!(s.execute("pattern.render", &json!({"pattern": 9})).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pattern_replaced_by_its_audio_plays_as_it_did() {
        type Change = fn(&mut Project);
        let cases: [(&str, Change); 5] = [
            ("as it comes", |_| ()),
            ("master volume", |p| p.mixer[0].volume = 0.5),
            ("panned channel", |p| p.channels[0].pan = -0.5),
            ("mixer track", |p| {
                p.channels[0].insert = 3;
                (p.mixer[3].volume, p.mixer[3].pan) = (0.5, 0.25);
            }),
            // Heard twice, an exchange of the sides or a reversal undoes itself.
            ("master strip", |p| {
                p.channels[0].pan = -0.5;
                let master = &mut p.mixer[0];
                (master.pan, master.width, master.swap, master.invert) = (0.25, 0.5, true, true);
            }),
        ];
        let mut heard = Vec::new();
        for (name, change) in cases {
            for master_fx in [false, true] {
                let (mut s, dir) = saved_session("render-level");
                s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
                s.execute("playlist.addClip", &json!({"start": 0})).unwrap();
                change(s.edit());
                let play = |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), 44100, PlayMode::Song, 0.0);
                let before = play(&s);
                s.execute("pattern.renderAndReplace", &json!({"master_fx": master_fx})).unwrap();
                let after = play(&s);
                // (Past the first millisecond, where a sampler fades in what it plays.)
                let sides = before.channels.iter().zip(&after.channels);
                let off = sides.flat_map(|(a, b)| a.iter().zip(b).skip(44)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
                assert!(before.frames() == after.frames() && before.peak() > 0.05, "{name}: {}", before.peak());
                heard.push((name, master_fx, before.peak(), after.peak(), off));
                std::fs::remove_dir_all(dir).unwrap();
            }
        }
        assert!(heard.iter().all(|(.., off)| *off < 1e-5), "(what, master_fx, peak before, peak after, most apart): {heard:#?}");
    }

    #[test]
    fn bounced_clips_play_through_each_mixer_track_once() {
        let mut heard = Vec::new();
        // Dry, the audio goes back through the track its clips played through, and the master.
        for (id, dry) in [("playlist.freezeTrack", false), ("playlist.consolidate", false), ("playlist.consolidate", true)] {
            let (mut s, dir) = saved_session("bounce-strips");
            s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
            s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
            let project = s.edit();
            project.channels[0].pan = -0.5;
            // Heard twice, an exchange of the sides or a reversal undoes itself.
            for insert in &mut project.mixer[..2] {
                (insert.volume, insert.pan, insert.width) = (0.75, 0.25, 0.5);
            }
            (project.mixer[0].swap, project.mixer[1].invert) = (true, true);
            let play = |s: &Session| loopcraft_audio::render_offline(s.project.clone(), s.bank(), 44100, PlayMode::Song, 0.0);
            let before = play(&s);
            s.execute(id, &json!({"track": 0, "clips": [0], "effects": !dry})).unwrap();
            let after = play(&s);
            // (Past the first millisecond, where a sampler fades in what it plays.)
            let sides = before.channels.iter().zip(&after.channels);
            let off = sides.flat_map(|(a, b)| a.iter().zip(b).skip(44)).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
            assert!(before.frames() == after.frames() && before.peak() > 0.05, "{id}: {}", before.peak());
            heard.push((id, dry, before.peak(), after.peak(), off));
            std::fs::remove_dir_all(dir).unwrap();
        }
        assert!(heard.iter().all(|(.., off)| *off < 1e-5), "(command, dry, peak before, peak after, most apart): {heard:#?}");
    }

    /// The song as it plays, with three seconds for what rings on after it.
    fn played(s: &Session) -> Vec<f32> {
        loopcraft_audio::render_offline(s.project.clone(), s.bank(), 44100, PlayMode::Song, 3.0).channels.swap_remove(0)
    }

    #[test]
    fn excess_clip_commands_leave_a_single_frozen_clip_alone() {
        let (mut s, dir) = saved_session("freeze-selection");
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        let before = s.project.clone();
        s.execute("playlist.freezeTrack", &json!({"track": 0, "tail": 0})).unwrap();
        for id in ["playlist.selectStacked", "playlist.selectOverlapping"] {
            assert_eq!(s.execute(id, &json!({})).unwrap()["clips"], json!([]));
        }
        assert_eq!(s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap()["restored"], 1);
        assert_eq!(s.project, before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn layered_arrangements_can_thaw_the_same_render_independently() {
        let (mut s, dir) = saved_session("layer-freeze");
        s.execute("arrangement.add", &json!({"name": "B"})).unwrap();
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        let originals = s.project.clips.clone();
        let channels = s.project.channels.clone();
        s.execute("playlist.freezeTrack", &json!({"track": 0, "tail": 0})).unwrap();
        let frozen = s.project.clips.clone();
        let heard = played(&s);
        assert!(heard.iter().any(|v| v.abs() > 1e-5));
        s.execute("arrangement.select", &json!({"arrangement": 0})).unwrap();
        s.execute("arrangement.layer", &json!({"arrangement": 1})).unwrap();
        s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap();
        assert_eq!(s.project.clips, originals);
        s.execute("arrangement.select", &json!({"arrangement": 1})).unwrap();
        assert_eq!(s.project.clips, frozen);
        assert!(played(&s) == heard);
        s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap();
        assert_eq!(s.project.channels, channels);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A clip group and the commands that pick clips reach the clips a track shows, not the
    /// originals a freeze keeps muted behind its audio.
    #[test]
    fn frozen_originals_stay_out_of_clip_groups_and_picked_clips() {
        let (mut s, dir) = saved_session("freeze-groups");
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        for track in [0, 1] {
            s.execute("playlist.addClip", &json!({"track": track, "start": 0})).unwrap();
        }
        s.execute("playlist.group", &json!({"clips": [0, 1]})).unwrap();
        let original = s.project.clips[0].clone();
        s.execute("playlist.freezeTrack", &json!({"track": 0, "tail": 0})).unwrap();
        assert!(s.project.clips[0].frozen_original());
        for muted in [true, false] {
            s.execute("playlist.muteClips", &json!({"clips": [1], "muted": muted})).unwrap();
            assert!(s.project.clips[0].muted && s.project.clips[1].muted == muted, "the original would sound on top of its render");
        }
        for (id, picked) in [("playlist.selectClipsInTime", json!([1, 2])), ("pattern.selectInPlaylist", json!([1]))] {
            assert_eq!(s.execute(id, &json!({"start": 0, "end": 96})).unwrap()["clips"], picked, "{id}");
        }
        assert_eq!(s.execute("playlist.removeClips", &json!({"clips": [1]})).unwrap()["removed"], 1);
        assert_eq!(s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap()["restored"], 1);
        assert_eq!(s.project.clips, [original]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_track_freezes_to_audio_that_plays_the_same_and_thaws_to_what_it_was() {
        let (mut s, dir) = saved_session("freeze");
        for step in [0, 4, 8, 12] {
            s.execute("channel.step", &json!({"channel": 0, "step": step})).unwrap();
        }
        // The kick plays through a reverb; another track plays the same pattern and is left alone.
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb"})).unwrap();
        for (track, start) in [(0, 0), (0, 384), (1, 0), (0, 768)] {
            s.execute("playlist.addClip", &json!({"track": track, "start": start})).unwrap();
        }
        s.execute("playlist.muteClips", &json!({"clips": [3]})).unwrap();
        let (before, heard) = (s.project.clone(), played(&s));

        let out = s.execute("playlist.freezeTrack", &json!({"track": 0, "tail": 3})).unwrap();
        let id = s.project.channels.last().unwrap().id;
        assert!(out["frozen"] == 2 && out["path"].as_str().unwrap().ends_with("Frozen 1.wav"), "{out}");
        for clip in [4, 0] {
            assert!(s.execute("playlist.makeUnique", &json!({"clip": clip})).is_err(), "the render and its originals share a freeze tag");
        }
        let state: Vec<_> = s.project.clips.iter().map(|c| (c.muted, c.audio.frozen, c.frozen_original())).collect();
        // The clip that was muted already is no part of it.
        assert_eq!(state, [(true, id, true), (true, id, true), (false, 0, false), (true, 0, false), (false, id, false)]);
        let frozen = s.project.clips.last().unwrap();
        assert!((frozen.track, frozen.start, &frozen.source) == (0, 0, &ClipSource::Audio { channel: id }) && frozen.len > 768, "it rings on: {frozen:?}");
        // What is heard is what was heard: to the float while the song lasts, and after it the
        // reverb's tail as far as a render follows one (it calls a block under -80 dB silence).
        let now = played(&s);
        let off = |frames: usize| heard.iter().zip(&now).take(frames).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        let song = (loopcraft_audio::ticks_to_secs(&before, 768) * 44100.0) as usize;
        assert!(
            heard.len().min(now.len()) > song + 44100 && off(song) < 1e-6 && off(usize::MAX) < 3e-4,
            "frozen playback is off by {} and {}",
            off(song),
            off(usize::MAX)
        );
        assert!(s.execute("playlist.freezeTrack", &json!({"track": 0})).unwrap_err().to_string().contains("frozen already"));

        // Thawed without the undo history: the project is what it was.
        let reloaded: Project = serde_json::from_str(&serde_json::to_string(&*s.project).unwrap()).unwrap();
        assert_eq!(reloaded, *s.project, "what is frozen is in the file");
        assert_eq!(s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap()["restored"], 2);
        assert!(*s.project == *before && Path::new(out["path"].as_str().unwrap()).is_file(), "the clips are back; the audio stays on disk");
        assert!(s.execute("playlist.unfreezeTrack", &json!({"track": 0})).is_err() && s.execute("playlist.freezeTrack", &json!({"track": 5})).is_err());

        // In the background the track freezes when the render is done, as one undo step.
        s.jobs.sliced = true;
        let job = s.execute("playlist.freezeTrack", &json!({"track": 0, "background": true})).unwrap();
        assert!(job["job"].is_u64() && *s.project == *before);
        while s.jobs.busy() {
            s.advance_jobs(1 << 20);
        }
        let done = s.jobs.finished.last().unwrap().result.clone().unwrap();
        assert!(done["frozen"] == 2 && s.project.clips.last().unwrap().len == 768 && s.project.clips[0].frozen_original(), "{done}");
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(*s.project == *before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_mixer_track_renders_to_its_stem_and_lands_on_the_first_empty_track() {
        let (mut s, dir) = saved_session("render-tracks");
        for step in [0, 4, 8, 12] {
            s.execute("channel.step", &json!({"channel": 0, "step": step})).unwrap();
        }
        s.execute("channel.set", &json!({"channel": 0, "insert": 3})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        s.execute("playlist.soloTrack", &json!({"track": 0})).unwrap();
        let recordings = dir.join("recordings");
        let refused = s.execute("mixer.renderTracks", &json!({"inserts": [3, 4]})).unwrap_err().to_string();
        assert!(refused.contains("silent") && !recordings.exists(), "{refused}");
        assert!(s.execute("mixer.renderTracks", &json!({"inserts": [99]})).is_err() && s.execute("mixer.renderTracks", &json!({"inserts": 3})).is_err());

        // The stem of the same track, as a Mixer-tracks export writes it.
        let stems = dir.join("stems");
        s.execute("file.export", &json!({"path": stems.to_str().unwrap(), "split": "tracks", "mode": "song"})).unwrap();
        let stem = std::fs::read_dir(&stems).unwrap().flatten().map(|f| f.path()).find(|f| f.file_name().unwrap().to_str().unwrap().starts_with("03 "));
        let read = |path: &Path| loopcraft_audiofile::decode(std::fs::read(path).unwrap(), Some("wav")).unwrap();
        let stem = read(&stem.unwrap());

        s.execute("mixer.set", &json!({"insert": 3, "name": "Drums"})).unwrap();
        s.execute("mixer.select", &json!({"insert": 3})).unwrap();
        let (before, steps) = (s.project.clone(), s.history().0.len());
        let out = s.execute("mixer.renderTracks", &json!({})).unwrap();
        let name = safe_name(&crate::package::insert_name(&s.project, 3));
        let path = out["files"][0].as_str().unwrap().to_string();
        assert!(out["files"].as_array().unwrap().len() == 1 && path.ends_with(&format!("{name}.wav")), "{out}");
        assert_eq!(out["placed"], json!([{"channel": 4, "clip": 1, "track": 1}]));
        let rendered = read(Path::new(&path));
        let lsb = 1.5 / f32::from(1u16 << 15) / 256.0;
        let off = rendered.channels.iter().flatten().zip(stem.channels.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(
            rendered.frames() == stem.frames() && rendered.channels.len() == 2 && off <= lsb,
            "{} frames against {}, off by {off}",
            rendered.frames(),
            stem.frames()
        );
        // One clip at the song's start on the first empty track, its channel at unity to the master.
        let clip = s.project.clips.last().unwrap();
        let ClipSource::Audio { channel } = clip.source else { panic!("{clip:?}") };
        let channel = s.project.channels.iter().find(|c| c.id == channel).unwrap();
        assert!(s.project.clips.len() == 2 && (clip.track, clip.start) == (1, 0), "{clip:?}");
        assert_eq!((channel.insert, channel.volume, channel.pan), (0, 1.0, 0.0));
        assert_eq!(s.history().0.len(), steps + 1);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(*s.project == *before && Path::new(&path).is_file(), "undo takes the clip back and leaves the file");

        // Never over an earlier file; left unplaced, the project stays as it is.
        let kept = s.execute("mixer.renderTracks", &json!({"inserts": [3, 0, 3], "place": false})).unwrap();
        let kept_files: Vec<&str> = kept["files"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert!(kept_files.len() == 2 && kept_files[0].ends_with("Master.wav") && kept_files[1].ends_with(&format!("{name} 2.wav")), "{kept}");
        assert!(kept["placed"] == json!([]) && *s.project == *before, "{kept}");

        // In the background the tracks it began with are placed when it is done, as one undo step.
        s.jobs.sliced = true;
        assert!(s.execute("mixer.renderTracks", &json!({"background": true})).unwrap()["job"].is_u64());
        s.execute("mixer.moveInsert", &json!({"insert": 3, "to": 4})).unwrap();
        let steps = s.history().0.len();
        while s.jobs.busy() {
            s.advance_jobs(1 << 20);
        }
        let done = s.jobs.finished.last().unwrap().result.clone().unwrap();
        assert!(done["files"][0].as_str().unwrap().ends_with(&format!("{name} 3.wav")) && s.project.clips.len() == 2, "{done}");
        assert_eq!(s.history().0.len(), steps + 1);
        assert_eq!(std::fs::read_dir(&recordings).unwrap().count(), 4);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mixer_track_renders_count_replayed_frames_against_the_limit() {
        let (mut s, dir) = saved_session("render-jump");
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("channel.set", &json!({"channel": 0, "insert": 3})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        let bar = s.project.bar_ticks();
        s.edit().clips[0].len = bar * 8;
        s.execute("marker.add", &json!({"tick": bar * 6, "kind": "jump", "to": 0})).unwrap();
        let before = s.project.clone();
        s.render_limit = 42 * RenderOptions::default().sample_rate as usize;
        let error = s.execute("mixer.renderTracks", &json!({"inserts": [0, 3]})).unwrap_err().to_string();
        assert!(error.contains("render frame limit"), "{error}");
        assert!(s.project == before && !dir.join("recordings").exists());
        let out = s.execute("mixer.renderTracks", &json!({"inserts": [0, 3], "place": false})).unwrap();
        assert_eq!(out["files"].as_array().unwrap().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn multiple_mixer_track_renders_respect_room_and_cancellation() {
        let (mut s, dir) = saved_session("multi-render");
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("channel.set", &json!({"channel": 0, "insert": 3})).unwrap();
        s.execute("playlist.addClip", &json!({"track": 0, "start": 0})).unwrap();
        s.edit().tracks.truncate(4);
        s.edit().tracks[1].locked = true;
        let recordings = dir.join("recordings");
        let before = s.project.clone();
        let pair = json!({"inserts": [0, 3]});
        let o = RenderOptions { mode: Range::Song, ..RenderOptions::default() };
        s.render_limit = ((o.seconds(&s).unwrap() + f64::from(o.tail)) * f64::from(o.sample_rate)).ceil() as usize + 1;
        assert!(s.execute("mixer.renderTracks", &pair).unwrap_err().to_string().contains("more than is rendered"));
        s.jobs.sliced = true;
        let job = s.execute("mixer.renderTracks", &json!({"inserts": [0,3], "background": true, "place": false})).unwrap();
        while s.jobs.busy() && std::fs::read_dir(&recordings).map_or(true, |mut files| files.next().is_none()) {
            s.poll_jobs();
        }
        assert!(s.jobs.busy() && std::fs::read_dir(&recordings).unwrap().flatten().all(|f| f.path().extension().unwrap() == "tmp"));
        s.cancel_jobs(job["job"].as_u64()).unwrap();
        assert!(!recordings.exists() && *before == *s.project);

        s.render_limit *= 2;
        let out = s.execute("mixer.renderTracks", &pair).unwrap();
        assert_eq!((out["placed"][0]["track"].as_u64(), out["placed"][1]["track"].as_u64()), (Some(2), Some(3)));
        let full = s.project.clone();
        s.render_limit = loopcraft_audio::MAX_RENDER_FRAMES;
        assert!(s.execute("mixer.renderTracks", &pair).unwrap_err().to_string().contains("empty unlocked"));
        assert!(*full == *s.project && std::fs::read_dir(&recordings).unwrap().count() == 2);
        s.execute("edit.undo", &json!({})).unwrap();
        assert!(s.project == before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_frozen_track_is_not_consolidated() {
        let (mut s, dir) = saved_session("consolidate-frozen");
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        for start in [0, 384] {
            s.execute("playlist.addClip", &json!({"track": 0, "start": start})).unwrap();
        }
        let before = s.project.clone();
        s.execute("playlist.freezeTrack", &json!({"track": 0, "tail": 0, "sample_rate": 8000})).unwrap();
        let frozen = s.project.clone();
        // Neither the frozen clip nor the track's time takes the hidden originals with it.
        for params in [json!({"clips": [2], "sample_rate": 8000}), json!({"track": 0, "start": 0, "end": 768, "sample_rate": 8000})] {
            let refused = s.execute("playlist.consolidate", &params).unwrap_err().to_string();
            assert!(refused.contains("unfreeze") && s.project == frozen, "{params}: {refused}");
        }
        assert_eq!(s.execute("playlist.unfreezeTrack", &json!({"track": 0})).unwrap()["restored"], 2);
        assert_eq!(s.project, before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_consolidated_clip_can_ring_on_past_its_clips() {
        let (mut s, dir) = saved_session("tail");
        s.execute("channel.step", &json!({"channel": 0, "step": 12})).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "reverb"})).unwrap();
        s.execute("playlist.addClip", &json!({"start": 0})).unwrap();
        let lens = |s: &mut Session, params: Value| {
            let out = s.execute("playlist.consolidate", &params).unwrap();
            let lens = (s.project.clips[0].len, s.sample(out["path"].as_str().unwrap()).unwrap().frames());
            s.execute("edit.undo", &json!({})).unwrap();
            lens
        };
        let (cut, rung) = (lens(&mut s, json!({"clips": [0], "sample_rate": 8000})), lens(&mut s, json!({"clips": [0], "sample_rate": 8000, "tail": 5})));
        let bar = (loopcraft_audio::ticks_to_secs(&s.project, 384) * 8000.0) as usize;
        assert!(cut.0 == 384 && cut.1.abs_diff(bar) < 2, "with no tail, the span: {cut:?}");
        assert!(rung.0 > 384 + 96 && rung.1 > bar + 4000 && rung.1 <= bar + 5 * 8000 + 1024, "the reverb rings on: {rung:?}");
        // Dry, there is no reverb to ring.
        let dry = lens(&mut s, json!({"clips": [0], "sample_rate": 8000, "tail": 5, "effects": false}));
        assert!(dry.0 < rung.0, "{dry:?} {rung:?}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn work_in_the_editor_on_a_rendered_file_is_kept_when_the_file_is_loaded_again() {
        let renders = [
            ("pattern.quickRender", json!({"sample_rate": 8000}), "path"),
            ("playlist.consolidate", json!({"clips": [0], "sample_rate": 8000}), "path"),
            ("mixer.renderTracks", json!({"inserts": [1], "sample_rate": 8000}), "files"),
        ];
        for (id, params, key) in renders {
            let (mut s, dir) = saved_session(&format!("rendered-edit-{id}"));
            for step in [0, 4, 8, 12] {
                s.execute("channel.step", &json!({"channel": 0, "step": step})).unwrap();
            }
            s.execute("playlist.addClip", &json!({"start": 0})).unwrap();
            let out = s.execute(id, &params).unwrap();
            let path = if key == "files" { out["files"][0].clone() } else { out[key].clone() };
            let path = path.as_str().unwrap_or_else(|| panic!("{id}: {out}")).to_string();
            let channel = s.project.channels.iter().position(|c| c.plugin.sample == path).unwrap();
            s.execute("audio.edit", &json!({"channel": channel})).unwrap();
            s.execute("audio.op", &json!({"op": "gain", "db": -6})).unwrap();
            let revision = s.sample_revision(&path);
            let other = s.execute("channel.add", &json!({"kind": "sampler"})).unwrap();
            let loaded = s.execute("channel.sample", &json!({"channel": other["channel"], "path": path})).unwrap();
            assert!(s.editor_pending() && s.sample_revision(&path) == revision, "{id}: the file is as it was rendered");
            assert_eq!(loaded["warnings"], json!([]), "{id}");
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn purging_keeps_the_channels_layered_under_one_with_notes() {
        let mut s = Session::default();
        for _ in 4..8 {
            s.execute("channel.add", &json!({"kind": "sampler"})).unwrap();
        }
        // The kick plays sampler 4, which plays 5; nothing plays 6, nor so 7 under it.
        for (channel, child) in [(0, 4), (4, 5), (6, 7)] {
            s.execute("channel.layer", &json!({"channel": channel, "children": [child]})).unwrap();
        }
        // A circle, as only a hand-edited file has one.
        let back = s.project.channels[4].id;
        s.edit().channels[5].settings.layer = vec![back];
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        let kept = s.project.channels[..6].to_vec();
        assert_eq!(s.execute("tools.purgeAudioClips", &json!({})).unwrap()["removed"], 2);
        assert_eq!(s.project.channels, kept);
        // With its notes gone, nothing plays the layer.
        s.execute("note.clear", &json!({"channel": 0})).unwrap();
        assert_eq!(s.execute("tools.purgeAudioClips", &json!({})).unwrap()["removed"], 2);
    }

    #[test]
    fn housekeeping_commands() {
        let (mut s, dir) = saved_session("housekeeping");
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        s.execute("pattern.quickRender", &json!({"sample_rate": 8000, "tail": 0.1})).unwrap();
        let out = s.execute("file.exportData", &json!({"path": dir.join("data").to_str().unwrap()})).unwrap();
        assert_eq!((out["copied"].as_array().unwrap().len(), out["missing"].as_array().unwrap().len()), (1, 0));
        assert_eq!(s.execute("tools.purgeAudioClips", &json!({})).unwrap()["removed"], 0, "the render is on the playlist");
        s.execute("playlist.removeClip", &json!({"clip": 0})).unwrap();
        assert_eq!(s.execute("tools.purgeAudioClips", &json!({})).unwrap()["removed"], 1);
        assert_eq!(s.project.channels.len(), 4);
        let d = s.execute("help.diagnostics", &json!({})).unwrap();
        assert_eq!((d["project"]["channels"].as_u64(), d["project"]["notes"].as_u64()), (Some(4), Some(1)));
        // The desk as it starts out, in the layout the user has: the windows one keeps the mixer
        // closed until it is opened; tiled, it has its place under the rack.
        s.execute("view.layout", &json!({"tiled": false})).unwrap();
        (s.view.mixer, s.view.playlist, s.view.floating.playlist) = (true, false, true);
        s.execute("view.arrange", &json!({})).unwrap();
        assert!(!s.view.mixer && s.view.playlist && s.view.floating == crate::views::Floating::WINDOWS);
        s.execute("view.layout", &json!({"tiled": true})).unwrap();
        s.view.mixer = false;
        s.execute("view.arrange", &json!({})).unwrap();
        assert!(s.view.mixer && s.view.playlist && s.view.floating == crate::views::Floating::default());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// `Mixing.LOOPPROJ` is not listed, but is the file `Mixing.loopproj` names where case is
    /// ignored: it is refused there, and left alone where it is another file.
    #[test]
    fn a_template_file_with_its_extension_in_capitals_is_not_written_over() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let capitals = dir.join(format!("Capitals.{}", PROJECT_EXTENSION.to_uppercase()));
        std::fs::write(&capitals, b"mine").unwrap();
        let same_file = dir.join(format!("Capitals.{PROJECT_EXTENSION}")).exists();
        let saved = s.execute("file.saveAsTemplate", &json!({"name": "Capitals"}));
        assert_eq!(saved.is_err(), same_file, "{saved:?}");
        assert_eq!(std::fs::read(&capitals).unwrap(), b"mine");
        if same_file {
            // Replaced under another spelling, it is named, written and kept as the folder spells it.
            assert_eq!(template_taken("capitals", None).as_deref(), Some("Capitals"));
            let replaced = s.execute("file.saveAsTemplate", &json!({"name": "capitals", "replace": true})).unwrap();
            assert_eq!((replaced["template"].as_str(), replaced["replaced"].as_bool()), (Some("Capitals"), Some(true)));
            assert_ne!(std::fs::read(&capitals).unwrap(), b"mine");
            let spelled: Vec<_> = std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .map(|e| e.file_name())
                .filter(|f| f.to_string_lossy().to_lowercase().starts_with("capitals."))
                .collect();
            assert_eq!(spelled, [capitals.file_name().unwrap()]);
        }
        for name in templates(None).into_iter().filter(|name| name == "Capitals") {
            std::fs::remove_file(dir.join(format!("{name}.{PROJECT_EXTENSION}"))).unwrap();
        }
        let _ = std::fs::remove_file(&capitals);
    }

    /// A stand-in for a file system this machine may not have: its entries, and which of them it
    /// opens for a name.
    struct StandIn(Vec<String>, fn(&str) -> String);

    impl Folder for StandIn {
        fn opens(&self, file: &str) -> Option<String> {
            self.0.iter().find(|own| (self.1)(own) == (self.1)(file)).cloned()
        }
    }

    /// The entry the file system opens for the name wins over a listed template that is only the
    /// same once normalised; only where it opens none is the listing searched.
    #[test]
    fn the_file_the_file_system_opens_for_the_name_is_the_template_taken() {
        let ext = PROJECT_EXTENSION;
        let upper = ext.to_uppercase();
        // NTFS ignores case but keeps normalisation forms apart.
        let ntfs = |name: &str| name.to_uppercase();
        let folder = StandIn(vec![format!("Caf\u{e9}.{upper}"), format!("Cafe\u{301}.{ext}"), format!("Mixing.{upper}")], ntfs);
        let listed = ["Cafe\u{301}".to_string()];
        let taken = |typed| taken_in(&folder, &listed, typed);
        assert_eq!(taken("Caf\u{e9}"), Some(format!("Caf\u{e9}.{upper}")));
        assert_eq!(taken("mixing"), Some(format!("Mixing.{upper}")));
        assert_eq!(taken("mastering"), None);
        // HFS+ ignores case and normalisation, and keeps accents decomposed.
        let folder = StandIn(vec![format!("Cafe\u{301}.{upper}")], folded);
        assert_eq!(taken_in(&folder, &[], "caf\u{e9}"), Some(format!("Cafe\u{301}.{upper}")));
        // Opened nowhere (a folder that tells them apart): the listed one the same once composed.
        let folder = StandIn(vec![format!("Cafe\u{301}.{ext}")], |name| name.to_string());
        assert_eq!(taken_in(&folder, &listed, "caf\u{e9}"), Some(format!("Cafe\u{301}.{ext}")));
        // Both accent forms and `Cafe_` in such a folder: each spelling is its own file.
        let spellings = ["Cafe\u{301}", "Caf\u{e9}", "Cafe_"];
        let folder = StandIn(spellings.iter().map(|own| format!("{own}.{ext}")).collect(), |name| name.to_string());
        let listed = spellings.map(str::to_string);
        assert_eq!(spellings.map(|typed| taken_in(&folder, &listed, typed)), spellings.map(|own| Some(format!("{own}.{ext}"))));
        // Only `Cafe_`, as earlier versions saved a decomposed `Café`: that name still finds it.
        let folder = StandIn(vec![format!("Cafe_.{ext}")], |name| name.to_string());
        assert_eq!(taken_in(&folder, &["Cafe_".to_string()], "Cafe\u{301}"), Some(format!("Cafe_.{ext}")));
        assert_eq!(stem(&format!("my.song.{ext}")), "my.song");
    }

    /// On a real folder, the entry opened for a name is found as the folder spells it.
    #[test]
    fn the_file_opened_for_a_name_is_found_in_a_real_folder() {
        let dir = std::env::temp_dir().join(format!("loopcraft-opened-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mixing, cafe) = (format!("Mixing.{PROJECT_EXTENSION}"), format!("Cafe\u{301}.{PROJECT_EXTENSION}"));
        for file in [&mixing, &cafe] {
            std::fs::write(dir.join(file), b"mine").unwrap();
        }
        let folder = UserFolder::open(dir.clone(), None).unwrap();
        let folder = Disk(&folder);
        let found = [&mixing, &cafe, &format!("Mastering.{PROJECT_EXTENSION}")].map(|file| folder.opens(file));
        // Where the folder ignores case or normalisation, another spelling opens the same entry.
        let other = [format!("mixing.{PROJECT_EXTENSION}"), format!("Caf\u{e9}.{PROJECT_EXTENSION}")].map(|file| folder.opens(&file));
        let alike = [dir.join(format!("mixing.{PROJECT_EXTENSION}")).exists(), dir.join(format!("Caf\u{e9}.{PROJECT_EXTENSION}")).exists()];
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, [Some(mixing.clone()), Some(cafe.clone()), None]);
        assert_eq!(other, [alike[0].then_some(mixing), alike[1].then_some(cafe)]);
    }

    /// A template that is a link (`Mixing` to a `Backup` in the same folder) is its own entry, not
    /// the one it leads to, so replacing it never writes over `Backup`; NTFS compares names by case
    /// only.
    #[test]
    fn a_template_that_is_a_link_is_its_own_entry_not_the_one_it_leads_to() {
        assert!(same_ignoring_case(&format!("Mixing.{PROJECT_EXTENSION}"), &format!("mixing.{}", PROJECT_EXTENSION.to_uppercase())));
        assert!(!same_ignoring_case("Backup", "mixing") && !same_ignoring_case("Caf\u{e9}", "Cafe\u{301}"));
        #[cfg(unix)]
        {
            let dir = std::env::temp_dir().join(format!("loopcraft-linked-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (mixing, backup) = (dir.join(format!("Mixing.{PROJECT_EXTENSION}")), dir.join(format!("Backup.{PROJECT_EXTENSION}")));
            std::fs::write(&backup, b"backup").unwrap();
            std::os::unix::fs::symlink(&backup, &mixing).unwrap();
            let found = (is_entry(&mixing, &backup), is_entry(&mixing, &mixing));
            std::fs::remove_dir_all(&dir).unwrap();
            assert_eq!(found, (false, true));
        }
    }

    /// Where a folder tells them apart, `Å` (U+212B) and `Å` (U+00C5) are two templates, and so are
    /// a decomposed `Café` and a composed one: each name opens and replaces its own, and leaves the
    /// other alone.
    #[test]
    fn a_template_spelled_exactly_as_typed_is_the_one_opened_and_replaced() {
        for names in [["\u{212b}", "\u{c5}"], ["Cafe\u{301}", "Caf\u{e9}"]] {
            spelled_exactly_as_typed(names);
        }
    }

    fn spelled_exactly_as_typed(names: [&str; 2]) {
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let files = names.map(|name| dir.join(format!("{name}.{PROJECT_EXTENSION}")));
        let mut s = Session::default();
        for (file, bpm) in files.iter().zip([90.0, 140.0]) {
            std::fs::write(file, serde_json::to_vec(&Project { tempo: bpm, ..Project::default() }).unwrap()).unwrap();
        }
        let tempo = |file: &PathBuf| std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Project>(&b).ok()).map(|p| p.tempo);
        // A folder that normalises Unicode (HFS+, APFS) holds one file for both.
        let apart = tempo(&files[0]) == Some(90.0);
        let mut heard = Vec::new();
        for (name, other) in names.iter().zip(files.iter().rev()) {
            let before = std::fs::read(other).unwrap();
            s.execute("file.newFromTemplate", &json!({"template": name})).unwrap();
            let opened = s.project.tempo;
            s.execute("transport.tempo", &json!({"bpm": opened + 1.0})).unwrap();
            let replaced = s.execute("file.saveAsTemplate", &json!({"name": name, "replace": true})).map(|r| r["template"].clone()).ok();
            heard.push((opened, replaced, template_taken(name, None), std::fs::read(other).unwrap() == before));
        }
        let after = files.each_ref().map(tempo);
        for file in &files {
            let _ = std::fs::remove_file(file);
        }
        if !apart {
            return;
        }
        let expected = |name: &str, bpm: f32| (bpm, Some(json!(name)), Some(name.to_string()), true);
        assert_eq!(heard, [expected(names[0], 90.0), expected(names[1], 140.0)]);
        assert_eq!(after, [Some(91.0), Some(141.0)]);
    }

    /// A template the folder spells with a decomposed accent is found again by that spelling (the
    /// name the Replace question shows) and replaced in its own file, however the accent is typed.
    #[test]
    fn a_template_spelled_with_a_decomposed_accent_is_replaced_in_its_own_file() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let (decomposed, composed) = ("Cre\u{300}me", "cr\u{e8}me");
        let file = dir.join(format!("{decomposed}.{PROJECT_EXTENSION}"));
        std::fs::write(&file, b"mine").unwrap();
        let shown = template_taken(composed, None);
        let again = template_taken(decomposed, None);
        let mut saved = Vec::new();
        for (name, bpm) in [(decomposed, 100), (composed, 110)] {
            s.execute("transport.tempo", &json!({"bpm": bpm})).unwrap();
            saved.push(s.execute("file.saveAsTemplate", &json!({"name": name, "replace": true})).map(|r| r["template"].clone()).ok());
            saved.push(std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Project>(&b).ok()).map(|p| json!(p.tempo)));
        }
        let spelled: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("cr")))
            .collect();
        for f in &spelled {
            let _ = std::fs::remove_file(f);
        }
        assert_eq!((shown.as_deref(), again.as_deref()), (Some(decomposed), Some(decomposed)));
        assert_eq!(saved, [json!(decomposed), json!(100.0), json!(decomposed), json!(110.0)].map(Some));
        assert_eq!(spelled, [file], "no other file is made");
    }

    /// A template earlier versions saved for a decomposed `Café` as `Cafe_` is opened by that name,
    /// refused without `replace`, and replaced in its own file with it.
    #[test]
    fn a_template_saved_by_an_earlier_version_is_found_by_the_name_it_was_saved_as() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let typed = "Sore\u{301}e";
        let file = dir.join(format!("Sore_e.{PROJECT_EXTENSION}"));
        let old = serde_json::to_vec(&Project { tempo: 93.0, ..Project::default() }).unwrap();
        std::fs::write(&file, &old).unwrap();
        let opened = s.execute("file.newFromTemplate", &json!({"template": typed})).map(|_| s.project.tempo);
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        let refused = s.execute("file.saveAsTemplate", &json!({"name": typed}));
        let kept = std::fs::read(&file).unwrap();
        let replaced = s.execute("file.saveAsTemplate", &json!({"name": typed, "replace": true}));
        let after = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<Project>(&b).ok()).map(|p| p.tempo);
        let spelled: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase().starts_with("sor")))
            .collect();
        for f in &spelled {
            let _ = std::fs::remove_file(f);
        }
        assert_eq!(opened.ok(), Some(93.0));
        assert!(matches!(refused, Err(Error::BadParam(_))), "{refused:?}");
        assert_eq!(kept, old);
        assert_eq!(replaced.map(|r| (r["template"].clone(), r["replaced"].clone())).ok(), Some((json!("Sore_e"), json!(true))));
        assert_eq!((after, spelled), (Some(120.0), vec![file]), "no other file is made");
    }

    /// Earlier versions saved a composed `Rosé` as `Rosé` and a decomposed one as `Rose_`: with
    /// both files there, each spelling still opens and replaces the file it chose then.
    #[test]
    fn each_spelling_keeps_the_template_an_earlier_version_saved_it_as() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let files = ["Ros\u{e9}", "Rose_"].map(|stem| dir.join(format!("{stem}.{PROJECT_EXTENSION}")));
        for (file, bpm) in files.iter().zip([90.0, 140.0]) {
            std::fs::write(file, serde_json::to_vec(&Project { tempo: bpm, ..Project::default() }).unwrap()).unwrap();
        }
        let mut heard = Vec::new();
        for (typed, other) in ["Ros\u{e9}", "Rose\u{301}"].iter().zip(files.iter().rev()) {
            let before = std::fs::read(other).unwrap();
            let opened = s.execute("file.newFromTemplate", &json!({"template": typed})).map(|_| s.project.tempo).ok();
            let replaced = s.execute("file.saveAsTemplate", &json!({"name": typed, "replace": true})).map(|r| r["template"].clone()).ok();
            heard.push((opened, replaced, std::fs::read(other).unwrap() == before));
        }
        for file in &files {
            let _ = std::fs::remove_file(file);
        }
        assert_eq!(heard, [(Some(90.0), Some(json!("Ros\u{e9}")), true), (Some(140.0), Some(json!("Rose_")), true)]);
    }

    /// A template entry that is a link, to a file or to nowhere, is never saved through: the save
    /// is refused and names it, and neither where it leads nor the link changes.
    #[cfg(unix)]
    #[test]
    fn a_template_that_is_a_link_is_never_saved_through() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let file = |stem: &str| dir.join(format!("{stem}.{PROJECT_EXTENSION}"));
        let (live, target, dangling, nowhere) = (file("Linked"), file("Linked target"), file("Dangling"), file("Dangling target"));
        std::fs::write(&target, b"kept").unwrap();
        std::os::unix::fs::symlink(&target, &live).unwrap();
        std::os::unix::fs::symlink(&nowhere, &dangling).unwrap();
        let mut refused = Vec::new();
        for name in ["Linked", "Dangling"] {
            for replace in [false, true] {
                refused.push(s.execute("file.saveAsTemplate", &json!({"name": name, "replace": replace})).err().map(|e| e.to_string()));
            }
        }
        let after = (std::fs::read(&target).ok(), nowhere.exists(), live.is_symlink(), dangling.is_symlink());
        for f in [&live, &target, &dangling, &nowhere] {
            let _ = std::fs::remove_file(f);
        }
        for (r, name) in refused.iter().zip(["Linked", "Linked", "Dangling", "Dangling"]) {
            assert!(r.as_ref().is_some_and(|m| m.contains(&format!("'{name}' is a link"))), "{r:?}");
        }
        assert_eq!(after, (Some(b"kept".to_vec()), false, true, true));
    }

    /// A folder that tells case apart but keeps accents decomposed (HFSX) can hold `Café` and
    /// `café` as two templates: each, typed with a composed accent, replaces its own file only.
    #[test]
    fn a_decomposed_template_in_the_case_typed_is_the_one_replaced() {
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let files = ["Bise\u{301}", "bise\u{301}"].map(|name| dir.join(format!("{name}.{PROJECT_EXTENSION}")));
        for (file, bpm) in files.iter().zip([90.0, 140.0]) {
            std::fs::write(file, serde_json::to_vec(&Project { tempo: bpm, ..Project::default() }).unwrap()).unwrap();
        }
        let tempo = |file: &PathBuf| std::fs::read(file).ok().and_then(|b| serde_json::from_slice::<Project>(&b).ok()).map(|p| p.tempo);
        // A folder that ignores case holds one file for both.
        let apart = tempo(&files[0]) == Some(90.0);
        let mut heard = Vec::new();
        for (typed, (mine, other)) in ["Bis\u{e9}", "bis\u{e9}"].iter().zip(files.iter().zip(files.iter().rev())) {
            let before = std::fs::read(other).unwrap();
            s.execute("transport.tempo", &json!({"bpm": 100})).unwrap();
            let saved = s.execute("file.saveAsTemplate", &json!({"name": typed, "replace": true})).is_ok();
            heard.push((saved, tempo(mine), std::fs::read(other).unwrap() == before));
        }
        for file in &files {
            let _ = std::fs::remove_file(file);
        }
        if apart {
            assert_eq!(heard, [(true, Some(100.0), true), (true, Some(100.0), true)]);
        }
    }

    /// A file the folder's listing does not show is not written over either.
    #[cfg(unix)]
    #[test]
    fn a_template_file_that_is_not_listed_is_refused_unless_replace_is_given() {
        use std::os::unix::fs::PermissionsExt;
        let mut s = Session::default();
        let dir = templates_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(format!("Unlisted.{PROJECT_EXTENSION}"));
        std::fs::write(&file, b"mine").unwrap();
        // The folder can be written to but not listed.
        let mode = std::fs::metadata(&dir).unwrap().permissions();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o300)).unwrap();
        let (listed, taken) = (templates(None), template_taken("Unlisted", None));
        let refused = s.execute("file.saveAsTemplate", &json!({"name": "Unlisted"}));
        // One spelled otherwise is another file here, but the same template.
        let other = s.execute("file.saveAsTemplate", &json!({"name": "unlisted"}));
        let kept = std::fs::read(&file).unwrap();
        let replaced = s.execute("file.saveAsTemplate", &json!({"name": "Unlisted", "replace": true}));
        std::fs::set_permissions(&dir, mode).unwrap();
        // The entries spelled either way: one where case is ignored or not, unless one was made.
        let spelled: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|f| f.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == format!("unlisted.{PROJECT_EXTENSION}")))
            .collect();
        for f in &spelled {
            let _ = std::fs::remove_file(f);
        }
        if !listed.is_empty() {
            return; // Run as root: the folder lists all the same.
        }
        assert_eq!(taken.as_deref(), Some("Unlisted"));
        for refused in [refused, other] {
            assert!(matches!(&refused, Err(Error::Io(why)) if why.contains("cannot tell")), "{refused:?}");
        }
        assert_eq!(spelled, std::slice::from_ref(&file), "nothing is written beside it");
        assert_eq!(kept, b"mine");
        assert_eq!(replaced.unwrap()["replaced"], true);
    }

    #[test]
    fn a_template_name_in_use_is_refused_unless_replace_is_given() {
        let mut s = Session::default();
        s.execute("transport.tempo", &json!({"bpm": 87})).unwrap();
        assert_eq!(s.execute("file.saveAsTemplate", &json!({"name": "Jam"})).unwrap()["replaced"], false);
        let file = templates_dir().unwrap().join(format!("Jam.{PROJECT_EXTENSION}"));
        let before = std::fs::read(&file).unwrap();
        s.execute("transport.tempo", &json!({"bpm": 120})).unwrap();
        // The same file name, however it is typed, is refused, and the old file stays as it was.
        for name in ["Jam", "jam", " JAM "] {
            for p in [json!({"name": name}), json!({"name": name, "replace": false})] {
                assert!(matches!(s.execute("file.saveAsTemplate", &p), Err(Error::BadParam(_))), "{p}");
            }
        }
        assert_eq!((std::fs::read(&file).unwrap(), templates(None)), (before, vec!["Jam".to_string()]));
        // Asked to, it replaces: still one template, now with the project as it is.
        assert_eq!(s.execute("file.saveAsTemplate", &json!({"name": "jam", "replace": true})).unwrap()["replaced"], true);
        assert_eq!((templates(None), own_template("Jam", None).unwrap().unwrap().tempo), (vec!["Jam".to_string()], 120.0));
    }

    #[test]
    fn templates_and_project_info() {
        let mut s = Session::default();
        s.execute("transport.tempo", &json!({"bpm": 87})).unwrap();
        let info = s.execute("options.projectInfo", &json!({"author": "Ada", "comments": "x".repeat(9000)})).unwrap();
        assert_eq!((info["author"].as_str(), info["comments"].as_str().map(str::len)), (Some("Ada"), Some(4000)));
        let name = format!("Slow jam {}", std::process::id());
        assert_eq!(s.execute("file.saveAsTemplate", &json!({"name": format!("{name}/..")})).unwrap()["template"], format!("{name}___"));
        s.execute("file.saveAsTemplate", &json!({"name": name})).unwrap();
        assert!(templates(None).contains(&name));
        assert_eq!(template(&name, None).unwrap().unwrap().tempo, 87.0);
        let mut fresh = Session::default();
        fresh.execute("file.newFromTemplate", &json!({"template": name})).unwrap();
        assert_eq!((fresh.project.tempo, fresh.project.info.author.as_str(), fresh.path.is_none()), (87.0, "Ada", true));
        assert!(fresh.execute("file.newFromTemplate", &json!({"template": "no such template"})).is_err());
        assert!(s.execute("file.saveAsTemplate", &json!({"name": "  "})).is_err());

        // `own` opens only one of the user's, even one named as a built-in project or a starter.
        for built_in in ["empty", "Mixing"] {
            let own = built_in;
            s.execute("file.saveAsTemplate", &json!({"name": own})).unwrap();
            let mut fresh = Session::default();
            fresh.execute("file.newFromTemplate", &json!({"template": own, "own": true})).unwrap();
            assert_eq!(fresh.project.tempo, 87.0, "{own}: the user's");
            fresh.execute("file.newFromTemplate", &json!({"template": own, "own": false})).unwrap();
            assert_eq!(
                fresh.project.tempo == 87.0,
                built_in == "Mixing",
                "{own}: without own, the built-in empty project, or the user's over a starter as before"
            );
            std::fs::remove_file(templates_dir().unwrap().join(format!("{own}.{PROJECT_EXTENSION}"))).unwrap();
        }
        // A template of the user's spelled `mixing`: `mixing` opens it, `Mixing` the starter as
        // before where the folder tells the two apart, and saving `Mixing` still asks.
        s.execute("file.saveAsTemplate", &json!({"name": "mixing"})).unwrap();
        let apart = !templates_dir().unwrap().join(format!("Mixing.{PROJECT_EXTENSION}")).exists();
        let opened = ["mixing", "Mixing"].map(|name| {
            let mut fresh = Session::default();
            fresh.execute("file.newFromTemplate", &json!({"template": name})).unwrap();
            fresh.project.tempo == 87.0
        });
        let refused = s.execute("file.saveAsTemplate", &json!({"name": "Mixing"})).is_err();
        std::fs::remove_file(templates_dir().unwrap().join(format!("mixing.{PROJECT_EXTENSION}"))).unwrap();
        assert_eq!((opened, refused), ([true, !apart], true), "the user's mixing, then the starter where the folder tells them apart");
        let mut fresh = Session::default();
        assert!(fresh.execute("file.newFromTemplate", &json!({"template": "Mixing", "own": true})).is_err(), "a starter is not one of yours");
        assert!(fresh.execute("file.newFromTemplate", &json!({"template": "no such template", "own": true})).is_err());
        assert_eq!(fresh.project, Session::default().project, "and a refusal leaves the project as it was");

        // One from a newer version says what was left out of it, by its name or as one's own; another says nothing.
        let file = templates_dir().unwrap().join(format!("{name}.{PROJECT_EXTENSION}"));
        for newer in [false, true] {
            if newer {
                let mut doc = serde_json::to_value(Project::default()).unwrap();
                doc["version"] = json!(loopcraft_project::VERSION + 1);
                doc["channels"][0]["plugin"]["kind"] = json!("future-synth");
                std::fs::write(&file, serde_json::to_vec(&doc).unwrap()).unwrap();
            }
            for own in [false, true] {
                let out = Session::default().execute("file.newFromTemplate", &json!({"template": name, "own": own})).unwrap();
                assert_eq!((out.is_null(), out["warnings"].to_string().contains("newer LoopCraft")), (!newer, newer), "own: {own}, {out}");
            }
        }

        // `own` takes a file's own name, as file.templates lists it, not the name cleaned as saving
        // cleans it: two files that clean to the same name each open as themselves.
        let dir = templates_dir().unwrap();
        for (stem, bpm) in [("Live.Take", 101.0), ("Live_Take", 102.0)] {
            std::fs::write(dir.join(format!("{stem}.{PROJECT_EXTENSION}")), serde_json::to_vec(&Project { tempo: bpm, ..Project::default() }).unwrap())
                .unwrap();
        }
        let opened = |stem: &str| {
            let mut fresh = Session::default();
            fresh.execute("file.newFromTemplate", &json!({"template": stem, "own": true})).ok().map(|_| fresh.project.tempo)
        };
        assert_eq!((opened("Live.Take"), opened("Live_Take")), (Some(101.0), Some(102.0)));
        std::fs::remove_file(dir.join(format!("Live_Take.{PROJECT_EXTENSION}"))).unwrap();
        assert_eq!(opened("Live.Take"), Some(101.0), "and alone");
        assert_eq!((opened("Live_Take"), opened("../Live.Take")), (None, None), "only a file the folder lists");
    }
}
