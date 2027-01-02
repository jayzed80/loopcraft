//! The command registry. Each command takes a JSON object; indexes that are left out fall back to
//! the current selection, so `channel.set {"volume": 0.5}` edits the selected channel.

use std::collections::HashSet;

use loopcraft_audio::ticks_to_secs;
use loopcraft_project::{
    AudioProps, AutoPoint, AutomationClip, Channel, ChannelSettings, Clip, ClipSource, EffectSlot, Insert, MASTER_PITCH, MAX_TICK, NOTE_COLORS, Note, Pattern,
    Plugin, PluginKind, Project, ROOT_KEY, Rgb, STEP, TEMPO_RANGE, TRACK_HEIGHT, Target, Track, Untrimmed,
};
use serde_json::{Value, json};

use crate::package::{EXPORT_PARAMS, Format, Split, export, export_as_named};
use crate::steps::{MANY, each, is_step};
use crate::{Error, PROJECT_EXTENSION, Result, Session, View, midiio, prefs, templates};

#[derive(Clone, Copy)]
pub struct Command {
    pub id: &'static str,
    pub label: &'static str,
    /// Menu path (`File/Save`); empty for commands without a menu item.
    pub menu: &'static str,
    pub shortcut: &'static str,
    /// Human-readable parameter list for `commands` listings.
    pub params: &'static str,
    /// Whether a project change made by this command is an undo step.
    pub history: bool,
    /// Whether a run under the drag key of the gesture in progress starts from the project as the
    /// gesture found it, so the command's amounts are totals since the gesture began.
    pub from_gesture_base: bool,
    /// Where the shortcut works: empty for everywhere, else only while that place has the keyboard
    /// ([`PLAYLIST_GRID`]). There the place runs the command itself, with what it knows (its
    /// cursor); a shortcut only clashes with the shortcuts of commands of the same place.
    pub scope: &'static str,
    pub run: fn(&mut Session, &Value) -> Result<Value>,
}

/// The scope of the commands whose shortcuts work on the playlist's grid while its keyboard cursor
/// is there.
pub const PLAYLIST_GRID: &str = "playlist.grid";

pub(crate) const fn cmd(
    id: &'static str,
    label: &'static str,
    menu: &'static str,
    shortcut: &'static str,
    params: &'static str,
    run: fn(&mut Session, &Value) -> Result<Value>,
) -> Command {
    Command { id, label, menu, shortcut, params, history: true, from_gesture_base: false, scope: "", run }
}

pub(crate) const fn no_history(mut c: Command) -> Command {
    c.history = false;
    c
}

/// Marks `c` as taking totals since its gesture began: see [`Command::from_gesture_base`].
pub(crate) const fn gesture_relative(mut c: Command) -> Command {
    c.from_gesture_base = true;
    c
}

/// A command whose shortcut works only in `scope` (see [`Command::scope`]).
pub(crate) const fn scoped(scope: &'static str, mut c: Command) -> Command {
    c.scope = scope;
    c
}

pub const CORE: &[Command] = &[
    no_history(cmd("file.new", "New", "File/New", "Ctrl+N", "", file_new)),
    no_history(cmd(
        "file.newFromTemplate",
        "Empty project",
        "File/New from template/Empty",
        "",
        "template? (basic, empty, a starter or one of yours: see file.templates), own? (true: only the one of yours whose file is named exactly that, as file.templates lists it, even basic or empty)",
        file_new_from_template,
    )),
    no_history(cmd("file.open", "Open…", "File/Open…", "Ctrl+O", "path", file_open)),
    cmd("file.save", "Save", "File/Save", "Ctrl+S", "path?", file_save),
    cmd("file.saveAs", "Save as…", "File/Save as…", "Ctrl+Shift+S", "path", file_save_as),
    cmd("file.export", "WAV file…", "File/Export/WAV file…", "Ctrl+R", EXPORT_PARAMS, export_as_named),
    cmd("file.saveNewVersion", "Save new version", "File/Save new version", "Ctrl+Alt+S", "", file_save_new_version),
    no_history(cmd("file.revert", "Revert to saved", "File/Revert to saved", "", "", file_revert)),
    cmd("file.importMidi", "MIDI file…", "File/Import/MIDI file…", "", midiio::IMPORT_PARAMS, midiio::import_midi),
    cmd("file.exportMidi", "MIDI file…", "File/Export/MIDI file…", "", midiio::EXPORT_PARAMS, midiio::export_midi),
    cmd("file.exportStems", "All channels as WAV files…", "File/Export/All channels as WAV files…", "", EXPORT_PARAMS, |s, p| {
        export(s, p, Format::Wav, Split::Channels)
    }),
    no_history(cmd("file.exit", "Exit", "File/Exit", "Alt+F4", "", |s, _| {
        // Closing the window is the frontend's: it takes the request on its next frame.
        (s.view.tools.exit, s.exit_grants) = (true, s.grants().cloned());
        Ok(json!({"exit": true}))
    })),
    cmd("help.welcome", "Welcome", "Help/Welcome", "", "open? (toggles when omitted)", |s, p| toggle(s, p, |v| &mut v.welcome)),
    cmd("help.about", "About LoopCraft", "Help/About LoopCraft", "", "open?", |s, p| toggle(s, p, |v| &mut v.about)),
    cmd("file.importSample", "Audio file…", "File/Import/Audio file…", "", "path, name?", file_import_sample),
    no_history(cmd(
        "file.openDemo",
        "Open demo song",
        "File/Demo songs/First Light",
        "",
        "name? (First Light when omitted: see file.demos)",
        crate::songs::open,
    )),
    no_history(cmd("edit.undo", "Undo", "Edit/Undo", "Ctrl+Z", "", |s, _| Ok(json!({"changed": s.step_history(true)?})))),
    no_history(cmd("edit.step", "Step through history", "", "", "steps (negative undoes, positive redoes)", |s, p| {
        let steps = need(p, "steps")? as i64;
        let (back, most) = (steps < 0, steps.unsigned_abs().min(1000));
        s.may_step(back, most as usize)?;
        let done = (0..most).take_while(|_| matches!(s.step_history(back), Ok(true))).count();
        Ok(json!({"moved": done}))
    })),
    no_history(cmd("edit.redo", "Redo", "Edit/Redo", "Ctrl+Shift+Z", "", |s, _| Ok(json!({"changed": s.step_history(false)?})))),
    cmd("transport.play", "Play", "", "", "", |s, _| transport(s, Some(true))),
    cmd("transport.stop", "Stop", "", "", "", |s, _| transport(s, Some(false))),
    cmd("transport.toggle", "Play / stop", "", "Space", "", |s, _| transport(s, None)),
    cmd("transport.panic", "Stop sound", "Tools/Stop sound", "Ctrl+H", "", |s, _| {
        s.with_renderer(|r| r.seek(r.pos_ticks()));
        Ok(Value::Null)
    }),
    cmd(
        "options.metronome",
        "Metronome",
        "Options/Metronome",
        "Ctrl+M",
        "on? (toggles when neither it nor sound is given), sound? (beep|wood|cowbell|tick: what it and the count-in click with)",
        |s, p| {
            let on = flag(p, "on")?;
            let sound = p.get("sound");
            let mut result = json!({});
            if let Some(sound) = sound {
                let saved = prefs::set(s, &json!({"metronome_sound": sound}))?;
                if let Some(warning) = saved.get("warning") {
                    result["warning"] = warning.clone();
                }
            }
            s.metronome = on.unwrap_or(if sound.is_some() { s.metronome } else { !s.metronome });
            result["on"] = json!(s.metronome);
            result["sound"] = json!(prefs::with(|p| p.metronome_sound));
            Ok(result)
        },
    ),
    cmd("transport.halfSpeed", "Half speed", "", "", "on? (toggles when omitted)", |s, p| {
        s.half_speed = flag(p, "on")?.unwrap_or(!s.half_speed);
        Ok(json!({"on": s.half_speed, "active": s.half_speed_active(), "suspended": s.half_speed_suspended()}))
    }),
    cmd("options.typingKeyboard", "Typing keyboard to piano", "Options/Typing keyboard to piano", "Ctrl+T", "on? (toggles when omitted)", |s, p| {
        s.typing_keyboard = flag(p, "on")?.unwrap_or(!s.typing_keyboard);
        Ok(json!({"on": s.typing_keyboard}))
    }),
    cmd(
        "options.playCutNotes",
        "Play cut-off notes in clips",
        "Options/Play cut-off notes in clips",
        "",
        "on? (toggles when omitted): a pattern clip that starts inside a note plays what is left of it",
        |s, p| {
            let on = flag(p, "on")?.unwrap_or(!s.project.play_cut_notes);
            s.edit().play_cut_notes = on;
            Ok(json!({"on": on}))
        },
    ),
    cmd("transport.swing", "Set swing", "", "", "amount (0–1)", |s, p| {
        s.edit().swing = (need(p, "amount")? as f32).clamp(0.0, 1.0);
        Ok(json!({"amount": s.project.swing}))
    }),
    cmd("transport.seek", "Set song position", "", "", "tick", transport_seek),
    cmd("transport.tempo", "Set tempo", "", "", "bpm (10–522)", transport_tempo),
    cmd("transport.masterPitch", "Set master pitch", "", "", "cents (-1200–1200; 0 plays every note as written)", |s, p| {
        s.edit().master_pitch = (need(p, "cents")? as f32).clamp(-MASTER_PITCH, MASTER_PITCH);
        Ok(json!({"cents": s.project.master_pitch}))
    }),
    cmd("transport.mode", "Pattern / song mode", "", "L", "mode? (song|pattern; toggles when omitted)", transport_mode),
    cmd("channel.add", "Add channel", "", "", "kind? (plugin id), name?, sample? (path), preset?, at? (the row it takes; the end when omitted)", channel_add),
    cmd("channel.remove", "Delete channel", "", "", MANY, channel_remove),
    cmd("channel.clone", "Clone channel", "", "", MANY, |s, p| each(s, p, true, channel_clone)),
    cmd("channel.move", "Move channel", "", "", "channel?, to", channel_move),
    cmd(
        "channel.set",
        "Channel settings",
        "",
        "",
        "channel?, channels? (indexes; the rack's selection when neither is given), name?, volume? (0–1), pan? (-1–1), pitch? (semitones), muted?, solo?, insert?, color? (#rrggbb)",
        |s, p| each(s, p, false, channel_set),
    ),
    cmd("channel.param", "Set instrument parameter", "", "", "channel?, param (id or index), value", channel_param),
    cmd("channel.sample", "Load sample", "", "", "channel?, path (a Drum Pads kit takes it on its first free pad, as pads.load does)", channel_sample),
    cmd("channel.select", "Select channel", "", "", "channel", channel_select),
    cmd("channel.step", "Toggle step", "", "", "channel?, pattern?, step, on? (toggles when omitted)", channel_step),
    cmd(
        "channel.noteOn",
        "Preview note on",
        "",
        "",
        "channel?, key? (60), vel? (0.8), hold? (0–255: what channel.noteOff lets it go by; the key when omitted)",
        |s, p| preview(s, p, true),
    ),
    cmd("channel.noteOff", "Preview note off", "", "", "channel?, key? (60), hold? (as channel.noteOn was given)", |s, p| preview(s, p, false)),
    cmd("channel.bend", "Bend the pitch", "", "", "channel?, amount (-1–1: down or up the channel's bend range; 0 is the middle)", |s, p| {
        let (ch, amount) = (index(p, "channel", s.channel)?, num(p, "amount").unwrap_or(0.0) as f32);
        s.with_renderer(|r| r.bend(ch, amount));
        Ok(Value::Null)
    }),
    cmd("channel.pressure", "Key pressure", "", "", "channel?, key? (left out: every key held), amount (0–1)", |s, p| {
        let (ch, amount) = (index(p, "channel", s.channel)?, num(p, "amount").unwrap_or(0.0) as f32);
        let key = num(p, "key").map(|key| key.clamp(0.0, 127.0) as u8);
        s.with_renderer(|r| r.press(ch, key, amount));
        Ok(Value::Null)
    }),
    cmd("pattern.add", "New pattern", "Patterns/New pattern", "", "name?", pattern_add),
    cmd("pattern.firstEmpty", "Find first empty", "Patterns/Find first empty", "Shift+F4", "", |s, p| pattern_empty(s, p, false)),
    // The app asks for a name after this one; the no-naming variant only selects.
    cmd("pattern.nextEmpty", "Find next empty", "Patterns/Find next empty", "F4", "", |s, p| pattern_empty(s, p, true)),
    cmd("pattern.nextEmptyNoName", "Find next empty (no naming)", "Patterns/Find next empty (no naming)", "Ctrl+F4", "", |s, p| pattern_empty(s, p, true)),
    cmd("pattern.insert", "Insert one", "Patterns/Insert one", "", "pattern?", pattern_insert),
    cmd("pattern.moveUp", "Move up", "Patterns/Move up", "", "pattern?", |s, p| pattern_move(s, p, true)),
    cmd("pattern.moveDown", "Move down", "Patterns/Move down", "", "pattern?", |s, p| pattern_move(s, p, false)),
    cmd("pattern.transpose", "Transpose", "", "", "pattern?, patterns?, semitones", pattern_transpose),
    cmd("pattern.randomColor", "Random color", "Patterns/Random color", "", "pattern?", pattern_random_color),
    cmd("pattern.splitByChannel", "Split by channel", "Patterns/Split by channel", "", "pattern?", pattern_split),
    cmd("pattern.clone", "Clone", "Patterns/Clone", "Ctrl+B", "pattern?", pattern_clone),
    cmd("pattern.remove", "Delete", "Patterns/Delete", "", "pattern?", pattern_remove),
    cmd("pattern.clear", "Clear", "Patterns/Clear", "", "pattern?", pattern_clear),
    cmd("pattern.set", "Rename and color", "", "F2", "pattern?, name?, color? (#rrggbb)", pattern_set),
    cmd("pattern.select", "Select pattern", "", "", "pattern | delta", pattern_select),
    cmd(
        "note.add",
        "Add note",
        "",
        "",
        "channel?, pattern?, start (ticks), key, len? (ticks), vel? (0–1), pan? (-1–1), cutoff? (-1–1), resonance? (-1–1), release? (-1–1: the instrument's release times 2^(2×release)), slide? (a slide note), porta? (a portamento note), color? (0–15: its colour group)",
        note_add,
    ),
    cmd(
        "note.set",
        "Change note",
        "",
        "",
        "channel?, pattern?, index, start?, key?, len?, vel?, pan?, cutoff?, resonance?, release?, slide?, porta?, color?",
        note_set,
    ),
    cmd("note.remove", "Delete note", "", "", "channel?, pattern?, index", note_remove),
    gesture_relative(cmd(
        "note.edit",
        "Change notes",
        "",
        "",
        "channel?, pattern?, indexes? (all when omitted), dstart?, dkey?, dlen? (deltas; under a drag key, totals since the drag began), shortest? (ticks: no note ends up shorter), vel?, quantize? (grid in ticks)",
        note_edit,
    )),
    cmd("note.removeMany", "Delete notes", "", "", "channel?, pattern?, indexes? (all when omitted)", note_remove_many),
    cmd("note.stacked", "Find stacked duplicates", "", "", "channel?, pattern?", note_stacked),
    cmd("note.duplicate", "Duplicate notes", "", "Ctrl+D", "channel?, pattern?, indexes?, offset? (ticks; the notes' own span when omitted)", note_duplicate),
    cmd("edit.copy", "Copy", "Edit/Copy", "Ctrl+C", "channel?, pattern?, indexes?", |s, p| copy_notes(s, p, false)),
    cmd("edit.cut", "Cut", "Edit/Cut", "Ctrl+X", "channel?, pattern?, indexes?", |s, p| copy_notes(s, p, true)),
    cmd("edit.paste", "Paste", "Edit/Paste", "Ctrl+V", "channel?, pattern?, start? (ticks; the copied position when omitted)", paste_notes),
    cmd(
        "note.pastePattern",
        "Paste pattern notes",
        "",
        "",
        "from (the pattern whose notes for the channel are pasted), channel?, pattern?, start? (ticks; where that pattern's start lands, default 0)",
        paste_pattern,
    ),
    cmd("note.clear", "Delete all notes", "", "", "channel?, pattern?", note_clear),
    cmd("playlist.addClip", "Add clip", "", "", "track? (0), start (ticks), pattern? | audio (channel index), len? (ticks)", playlist_add_clip),
    cmd(
        "playlist.setClip",
        "Change clip",
        "",
        "",
        "clip, track?, start?, len? (moves the end; a reversed clip grows no further than its sample), offset?, untrimmed? ({lead, len} in ticks: the whole play a trimmed reversed clip is a part of, null for none), muted?, pattern?, preserveTrim? (keep offset and length instead of using the full replacement pattern); or clips (indexes) and dlen (ticks, the change of length), least? (ticks, the shortest a shortening leaves)",
        playlist_set_clip,
    ),
    cmd("playlist.removeClip", "Delete clip", "", "", "clip", playlist_remove_clip),
    cmd(
        "playlist.track",
        "Track settings",
        "",
        "",
        "track, name?, muted?, color? (#rrggbb), locked? (to the content it holds), height? (points, 16–280, or small, normal, large), insert? (the mixer track audio placed on it plays into; null unlinks it)",
        playlist_track,
    ),
    gesture_relative(cmd(
        "playlist.trackHeight",
        "Track height",
        "",
        "",
        "height? (points, 16–280, or small, normal, large), notches? (whole steps of 6 points from the height, or from each track's own; under a drag key, the total since the drag began), track? (every track when omitted)",
        playlist_track_height,
    )),
    cmd("playlist.resetEmptyTracks", "Reset empty playlist tracks", "Tools/Reset empty playlist tracks", "", "", playlist_reset_empty),
    cmd(
        "automation.add",
        "New automation clip",
        "",
        "",
        "target ({type: channel-volume|channel-pan|channel-param|insert-volume|insert-pan|effect-mix|effect-param|channel-plugin-param|effect-plugin-param|tempo, channel (id) | insert, slot?, param? (index), id? (an installed plugin's parameter id)}; tempo spans 10–522 BPM; a stretched audio clip under it follows the curve), name?, points? ([[tick, value 0–1], …]; else flat, a new target at its present value), place? (also put it in the playlist on a track picked as record.import picks one: the first unlocked track that plays (neither it nor its track group muted; a soloed track plays even when its group is muted) with no clips first)",
        automation_add,
    ),
    cmd("automation.points", "Set automation points", "", "", "automation, points ([[tick, value 0–1], …])", automation_points),
    cmd(
        "automation.point",
        "Add or move an automation point",
        "",
        "",
        "automation, tick, value (0–1), index? (moves that point, kept between its neighbours; adds one when omitted), slide? (the points after a moved one move with it, keeping their spacing; the automation editor's setting when omitted), or cancel:true with the same drag key to take back the last gesture",
        automation_point,
    ),
    cmd("automation.removePoint", "Delete automation point", "", "", "automation, index", automation_remove_point),
    cmd("automation.remove", "Delete automation clip", "", "", "automation", automation_remove),
    cmd("automation.favorite", "Star automation clip", "", "", "automation, on? (toggles when omitted)", automation_favorite),
    cmd(
        "mixer.set",
        "Mixer track settings",
        "",
        "",
        "insert?, inserts? (more tracks set alike, as one step), name?, volume? (0–2, 1 = 0 dB), pan?, invert? (reverse polarity), swap? (exchange left and right), width? (stereo width 0–2: 0 = mono, 1 = as it comes), muted?, solo?, bypass? (the whole effect chain), color?",
        mixer_set,
    ),
    cmd(
        "mixer.select",
        "Select mixer track",
        "",
        "",
        "insert, inserts? (tracks selected with it, whose faders move together; selecting one alone ends that)",
        mixer_select,
    ),
    cmd("mixer.addEffect", "Add effect", "", "", "insert?, kind (plugin id), preset?", mixer_add_effect),
    cmd("mixer.removeEffect", "Remove effect", "", "", "insert?, slot", mixer_remove_effect),
    cmd(
        "mixer.effect",
        "Effect settings",
        "",
        "",
        "insert?, slot, enabled?, mix? (0–1), smart_disable?, param? (id or index) + value?, sample? (the convolution reverb's impulse response file; empty for the synthesised space)",
        mixer_effect,
    ),
    cmd("view.browser", "Browser", "View/Browser", "Alt+F8", "open?", |s, p| toggle(s, p, |v| &mut v.browser)),
    cmd("view.channelRack", "Channel rack", "View/Channel rack", "F6", "open?", |s, p| toggle(s, p, |v| &mut v.channel_rack)),
    cmd("view.pianoRoll", "Piano roll", "View/Piano roll", "F7", "open?", |s, p| toggle(s, p, |v| &mut v.piano_roll)),
    cmd("view.playlist", "Playlist", "View/Playlist", "F5", "open?", |s, p| toggle(s, p, |v| &mut v.playlist)),
    cmd("view.mixer", "Mixer", "View/Mixer", "F9", "open?", |s, p| toggle(s, p, |v| &mut v.mixer)),
    cmd("view.closeAll", "Close all windows", "View/Close all windows", "F12", "", |s, _| {
        // Everything else is closed by default. The editors' switches and tools are not windows: they stay.
        let piano = crate::pianoroll::State { dialog: None, ..s.view.piano.clone() };
        let arrange = s.view.arrange.kept();
        let (theme, floating, snap, layout, frames) = (s.view.theme, s.view.floating, s.view.snap, s.view.layout, s.view.frames);
        // The pattern render dialog closes; the master effects choice it made is no window.
        let composer = crate::composer::State { bypass_master: s.view.composer.bypass_master, ..Default::default() };
        s.view = View {
            composer,
            browser: false,
            channel_rack: false,
            playlist: false,
            mixer: false,
            theme,
            piano,
            arrange,
            floating,
            snap,
            layout,
            frames,
            ..View::default()
        };
        Ok(Value::Null)
    }),
];

// ---- parameter helpers ----

pub(crate) fn num(p: &Value, key: &str) -> Option<f64> {
    p.get(key).and_then(Value::as_f64)
}

/// An optional number: `None` when left out; anything given that is no number (null too) is
/// refused rather than taken as left out.
pub(crate) fn maybe_num(p: &Value, key: &str) -> Result<Option<f64>> {
    match p.get(key) {
        None => Ok(None),
        Some(v) => v.as_f64().map(Some).ok_or_else(|| Error::BadParam(format!("'{key}' must be a number"))),
    }
}

pub(crate) fn need(p: &Value, key: &str) -> Result<f64> {
    num(p, key).ok_or_else(|| Error::BadParam(format!("'{key}' (number) is required")))
}

pub(crate) fn text<'a>(p: &'a Value, key: &str) -> Option<&'a str> {
    p.get(key).and_then(Value::as_str)
}

/// A JSON boolean or its numeric (0/1) or textual ("false"/"true") equivalent.
pub(crate) fn as_flag(value: &Value) -> Option<bool> {
    match value {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => match n.as_f64() {
            Some(1.0) => Some(true),
            Some(0.0) => Some(false),
            _ => None,
        },
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

pub(crate) fn flag(p: &Value, key: &str) -> Result<Option<bool>> {
    p.get(key).map(|value| as_flag(value).ok_or_else(|| Error::BadParam(format!("'{key}' must be true, false, 1 or 0")))).transpose()
}

/// A JSON value as an index or a count: a whole number of zero or more that fits one here (on
/// the web a `usize` is 32 bits: a larger number is no index, not another one's alias).
pub(crate) fn whole(v: &Value) -> Option<usize> {
    v.as_u64().and_then(|n| usize::try_from(n).ok())
}

/// [`whole`], also taking a whole number written with a fraction part (`0.0`), as clients send.
fn whole_valued(v: &Value) -> Option<usize> {
    let float = || v.as_f64().filter(|n| *n >= 0.0 && n.fract() == 0.0 && *n < u64::MAX as f64).and_then(|n| usize::try_from(n as u64).ok());
    whole(v).or_else(float)
}

/// An index parameter; the selection when omitted.
pub(crate) fn index(p: &Value, key: &str, default: usize) -> Result<usize> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => whole(v).ok_or_else(|| Error::BadParam(format!("'{key}' must be a non-negative integer"))),
    }
}

/// A required index parameter: a whole number of zero or more (`1.0` too). A negative or
/// fractional one names nothing, rather than the first or a nearby item.
pub(crate) fn need_index(p: &Value, key: &str) -> Result<usize> {
    let v = p.get(key).filter(|v| !v.is_null()).ok_or_else(|| Error::BadParam(format!("'{key}' (number) is required")))?;
    whole_valued(v).ok_or_else(|| Error::BadParam(format!("'{key}' must be a non-negative integer")))
}

/// A signed change (in ticks, keys, tracks or steps); nothing when omitted. Held to what a tick
/// can be either way, so that adding it to any position, length or index cannot overflow.
pub(crate) fn delta(p: &Value, key: &str) -> i64 {
    num(p, key).unwrap_or(0.0).clamp(-f64::from(u32::MAX), f64::from(u32::MAX)) as i64
}

pub(crate) fn tick(p: &Value, key: &str) -> Option<u32> {
    maybe_tick(p, key).ok().flatten()
}

/// [`tick`], refusing a value given as anything but a number ([`maybe_num`]).
pub(crate) fn maybe_tick(p: &Value, key: &str) -> Result<Option<u32>> {
    Ok(maybe_num(p, key)?.map(|v| v.clamp(0.0, f64::from(MAX_TICK)) as u32))
}

pub(crate) fn color(p: &Value) -> Result<Option<Rgb>> {
    let Some(hex) = text(p, "color") else { return Ok(None) };
    let h = hex.trim_start_matches('#');
    let byte = |i: usize| h.get(i..i + 2).and_then(|s| u8::from_str_radix(s, 16).ok());
    match (h.len(), byte(0), byte(2), byte(4)) {
        (6, Some(r), Some(g), Some(b)) => Ok(Some([r, g, b])),
        _ => Err(Error::BadParam(format!("color '{hex}' is not #rrggbb"))),
    }
}

pub(crate) fn missing(what: &str, i: usize) -> Error {
    Error::NotFound(format!("{what} {i}"))
}

pub(crate) fn set_f32(p: &Value, key: &str, target: &mut f32, min: f32, max: f32) {
    if let Some(v) = num(p, key) {
        *target = (v as f32).clamp(min, max);
    }
}

pub(crate) fn set_common(p: &Value, name: &mut String, rgb: &mut Rgb, muted: &mut bool) -> Result<()> {
    if let Some(n) = text(p, "name") {
        *name = n.chars().take(64).collect();
    }
    if let Some(c) = color(p)? {
        *rgb = c;
    }
    if let Some(m) = flag(p, "muted")? {
        *muted = m;
    }
    Ok(())
}

pub(crate) fn plugin_kind(p: &Value, generator: bool) -> Result<PluginKind> {
    let id = text(p, "kind").unwrap_or("sampler");
    PluginKind::from_id(id).filter(|k| k.is_generator() == generator).ok_or_else(|| {
        let known: Vec<_> = PluginKind::ALL.iter().filter(|k| k.is_generator() == generator).map(|k| k.id()).collect();
        Error::BadParam(format!("kind '{id}' is not one of {}", known.join(", ")))
    })
}

/// The parameter of a `kind` plugin that `param` (its id or its index) names.
pub(crate) fn param_index(kind: PluginKind, p: &Value) -> Option<usize> {
    match p.get("param")? {
        Value::String(id) => kind.param_index(id),
        v => whole(v),
    }
}

pub(crate) fn set_plugin_param(plugin: &mut Plugin, p: &Value) -> Result<()> {
    let value = need(p, "value")? as f32;
    match param_index(plugin.kind, p) {
        Some(i) if plugin.set(i, value) => Ok(()),
        _ => Err(Error::BadParam(format!("'param' must be one of: {}", plugin.kind.params().iter().map(|d| d.id).collect::<Vec<_>>().join(", ")))),
    }
}

pub(crate) fn channel_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Channel> {
    let i = index(p, "channel", s.channel)?;
    s.edit().channels.get_mut(i).ok_or_else(|| missing("channel", i))
}

pub(crate) fn pattern_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Pattern> {
    let i = index(p, "pattern", s.pattern)?;
    s.edit().patterns.get_mut(i).ok_or_else(|| missing("pattern", i))
}

/// The addressed channel's notes in the addressed pattern.
pub(crate) fn notes_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Vec<Note>> {
    let ch = index(p, "channel", s.channel)?;
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    Ok(pattern_mut(s, p)?.notes.entry(id).or_default())
}

pub(crate) fn insert_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut Insert> {
    let i = index(p, "insert", s.insert)?;
    s.edit().mixer.get_mut(i).ok_or_else(|| missing("mixer track", i))
}

// ---- file ----

fn file_new(s: &mut Session, _: &Value) -> Result<Value> {
    s.replace_project(prefs::new_project(), None)?;
    Ok(Value::Null)
}

pub(crate) fn path_of(p: &Value) -> Result<&str> {
    text(p, "path").filter(|p| !p.is_empty()).ok_or_else(|| Error::BadParam("'path' is required".into()))
}

fn file_open(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    s.may_read(path)?;
    // A recovery copy goes once its work is recovered or discarded: it opens untitled.
    let recovery = crate::autosave::is_recovery_file(std::path::Path::new(path));
    if recovery {
        s.may_answer_recovery()?;
    }
    // A package opens as File ▸ Open zipped loop package does: untitled, so not a recent project.
    // A project saved under a `.zip` name is JSON: only a file that starts as a zip is a package.
    let mut magic = [0; 2];
    let zipped = std::path::Path::new(path).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
        && std::fs::File::open(path).and_then(|mut file| std::io::Read::read_exact(&mut file, &mut magic)).is_ok()
        && magic == *b"PK";
    if zipped {
        return crate::package::open_zip(s, p, crate::package::MAX_PACKAGE_BYTES);
    }
    let bytes = s.read_file(path)?;
    let project = Project::from_json(&bytes).map_err(|e| Error::Io(format!("{path} is not a LoopCraft project: {e}")))?;
    // Saving over a newer file would lose what this version left out of it: it opens untitled, so
    // a save asks where to.
    let newer = project.version > loopcraft_project::VERSION || project.read_in_part.is_some();
    let mut warnings = if recovery { s.open_recovery_file(project)? } else { s.replace_project(project, (!newer).then(|| path.to_string()))? };
    if newer {
        warnings.push("it opens untitled, so that saving does not replace the newer file".into());
    }
    if recovery {
        warnings.push("it is a recovery copy and opens untitled: save it to a file of its own".into());
    } else {
        prefs::remember(s, path);
    }
    Ok(json!({"warnings": warnings}))
}

/// Never falls back to the open project's own file, as [`file_save`] does without a path.
fn file_save_as(s: &mut Session, p: &Value) -> Result<Value> {
    path_of(p)?;
    file_save(s, p)
}

/// Where [`file_save`] writes the project.
fn save_path(s: &Session, p: &Value) -> Result<String> {
    let mut path = match p.get("path") {
        None | Some(Value::Null) => s.path.clone().ok_or_else(|| Error::BadParam("'path' is required for a project that was never saved".into()))?,
        // A path that is given but is none is an error, not a save in place.
        Some(_) => path_of(p)?.to_string(),
    };
    if std::path::Path::new(&path).extension().is_none() {
        path = format!("{path}.{PROJECT_EXTENSION}");
    }
    s.destination(&path)?;
    Ok(path)
}

fn file_save(s: &mut Session, p: &Value) -> Result<Value> {
    let path = save_path(s, p)?;
    let json = project_bytes(s)?;
    let backup = s.may_back_up(&path).map_err(|e| e.to_string());
    let out = crate::workspace::write_project(&path, &json, backup).map_err(|e| Error::Io(format!("{path}: {e}")))?;
    Ok(finish_save(s, path, out))
}

/// The commands that write the project file. The session stores the installed plugins' current
/// state into the open project before it runs one, outside the step the command is compared with,
/// so the file holds what is heard without that counting as an edit.
const SAVES: [&str; 3] = ["file.save", "file.saveAs", "file.saveNewVersion"];

/// Whether command `id` with `params` is one of [`SAVES`] and has a file to write to: without one
/// it is refused, and no installed plugin is asked for its state.
pub(crate) fn saves(s: &Session, id: &str, params: &Value) -> bool {
    SAVES.contains(&id)
        && match id {
            "file.save" => save_path(s, params).is_ok(),
            "file.saveAs" => path_of(params).is_ok(),
            _ => s.path.is_some(),
        }
}

/// The project as saved: the session has stored the plugins' state into it (see [`SAVES`]).
fn project_bytes(s: &Session) -> Result<Vec<u8>> {
    serde_json::to_vec_pretty(&*s.project).map_err(|e| Error::Io(e.to_string()))
}

fn finish_save(s: &mut Session, path: String, mut out: Value) -> Value {
    s.path = Some(path.clone());
    s.dirty = false;
    s.clear_autosave();
    prefs::remember(s, &path);
    out["path"] = json!(path);
    out
}

fn file_import_sample(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?;
    let name = text(p, "name").map(str::to_string).or_else(|| std::path::Path::new(path).file_stem().and_then(|n| n.to_str()).map(str::to_string));
    channel_add(s, &json!({"kind": "sampler", "sample": path, "name": name}))
}

// ---- transport ----

fn transport(s: &mut Session, play: Option<bool>) -> Result<Value> {
    let mode = s.play_mode();
    let playing = s.with_renderer(|r| {
        if play.unwrap_or(!r.playing) {
            r.mode = mode;
            r.play();
        } else {
            r.stop();
        }
        r.playing
    });
    if !playing && s.record.disarm_on_stop {
        s.live.armed = false;
        // A record marker passed before this Stop must not arm Record again on the next frame.
        s.with_renderer(|r| r.take_record());
    }
    Ok(json!({"playing": playing}))
}

fn transport_seek(s: &mut Session, p: &Value) -> Result<Value> {
    let tick = need(p, "tick")?.clamp(0.0, f64::from(MAX_TICK));
    s.live.start = tick;
    s.with_renderer(|r| r.jump(tick));
    Ok(Value::Null)
}

fn transport_tempo(s: &mut Session, p: &Value) -> Result<Value> {
    s.edit().tempo = (need(p, "bpm")? as f32).clamp(TEMPO_RANGE.0, TEMPO_RANGE.1);
    Ok(json!({"bpm": s.project.tempo}))
}

fn transport_mode(s: &mut Session, p: &Value) -> Result<Value> {
    let song = match text(p, "mode") {
        Some("song") => true,
        Some("pattern") => false,
        None => !s.song_mode,
        Some(m) => return Err(Error::BadParam(format!("mode '{m}' is not song or pattern"))),
    };
    if song != s.song_mode {
        s.song_mode = song;
        // The playhead, and the start it remembers, mean something else in the other mode.
        s.live.start = 0.0;
        s.with_renderer(|r| r.seek(0.0));
        // (The pass of automation ends in autoedit::follow, once what is held in it is written.)
    }
    Ok(json!({"mode": if s.song_mode { "song" } else { "pattern" }}))
}

// ---- channels ----

/// Refuses `count` channels more, before anything is edited, when the rack has no room for all
/// of them ([`loopcraft_project::Project::has_room_for_channels`]). Every command that adds
/// channels asks it.
pub(crate) fn room_in_rack(s: &Session, count: usize) -> Result<()> {
    if s.project.has_room_for_channels(count) { Ok(()) } else { Err(rack_full()) }
}

/// What a channel the rack has no room for is refused with
/// ([`loopcraft_project::Project::add_channel`] adds none).
pub(crate) fn rack_full() -> Error {
    Error::BadParam(format!("the channel rack holds {} channels at most", loopcraft_project::MAX_CHANNELS))
}

/// The group a new channel is filed under: the one the rack shows, so it does not vanish as it is made.
pub(crate) fn shown_group(s: &Session) -> String {
    s.view.rack.filter.clone().filter(|group| crate::steps::groups(&s.project).contains(&group.as_str())).unwrap_or_default()
}

fn channel_add(s: &mut Session, p: &Value) -> Result<Value> {
    room_in_rack(s, 1)?;
    let kind = plugin_kind(p, true)?;
    let mut plugin = Plugin::new(kind);
    if let Some(preset) = text(p, "preset") {
        crate::presets::load(&mut plugin, preset, s.grants())?;
    }
    if let Some(sample) = text(p, "sample") {
        // (As channel.sample: the file plays as it comes, not through a preset's region of another.)
        (plugin.sample, plugin.part) = (sample.to_string(), None);
        plugin.let_in(sample);
    }
    let name = text(p, "name").unwrap_or(kind.label()).chars().take(64).collect();
    let group = shown_group(s);
    let was = channel_ids(s);
    let end = s.edit().add_channel(Channel { name, plugin, group, ..Channel::default() }).ok_or_else(rack_full)?;
    // `at` gives it a row among the others: they move down to make room.
    let i = index(p, "at", end)?.min(end);
    if let Some(below) = s.edit().channels.get_mut(i..) {
        below.rotate_right(1);
    }
    s.edit().follow_channels(&was);
    s.channel = i;
    let warnings = s.load_samples();
    Ok(json!({"channel": i, "id": s.project.channels.get(i).map(|c| c.id), "warnings": warnings}))
}

fn channel_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let rows = crate::steps::targets(s, p)?;
    if rows.is_empty() {
        return Ok(json!({"channels": 0}));
    }
    // Resolve the rows before any of them move. The whole selection leaves the rack at once,
    // so each arrangement needs cleaning only once.
    let channels = &s.project.channels;
    let focus = channels.get(s.channel).map(|c| c.id);
    let requested = rows.iter().rev().map(|&i| channels.get(i).map(|c| c.id).ok_or_else(|| missing("channel", i))).collect::<Result<Vec<_>>>()?;
    let mut ids = HashSet::new();
    let requested: Vec<_> = requested.into_iter().filter(|&id| ids.insert(id)).collect();
    if requested.len() == 1 {
        remove_channel_rows(s, &ids, &[], &[]);
    } else {
        // At the ID limit, one deletion can remove several rack rows.
        let removed: Vec<_> = channels.iter().enumerate().filter_map(|(i, c)| ids.contains(&c.id).then_some(i)).collect();
        // The usual descending delete order needs no simulation. With shared IDs, compute
        // each deletion's current rows from the rack alone, before walking the song.
        let mut groups = Vec::new();
        if removed.len() > requested.len() {
            let mut rack = channel_ids(s);
            for id in requested {
                let mut group = Vec::new();
                let mut row = 0;
                rack.retain(|&current| {
                    let keep = current != id;
                    if !keep {
                        group.push(row);
                    }
                    row += 1;
                    keep
                });
                groups.push(group);
            }
        }
        remove_channel_rows(s, &ids, &removed, &groups);
    }
    if let Some(at) = s.project.channels.iter().position(|c| Some(c.id) == focus) {
        s.channel = at;
    } else {
        // The focused channel went: the selected channels that are left stay the selection. The
        // focus goes to the first on show, or when the filter hides them all, to the next row on
        // show, which joins them, so they are selected again once they show.
        let marked = |c: &&Channel| s.view.rack.selected.contains(&c.id);
        let on_show: Vec<usize> = crate::steps::shown(s).collect();
        let first = on_show.iter().copied().find(|&i| s.project.channels.get(i).as_ref().is_some_and(marked));
        let left = s.project.channels.iter().any(|c| marked(&c));
        if let Some(first) = first {
            s.channel = first;
        } else if left {
            let landed = on_show.iter().copied().find(|&i| i >= s.channel).or(on_show.last().copied());
            if let Some((at, id)) = landed.and_then(|i| s.project.channels.get(i).map(|c| (i, c.id))) {
                s.channel = at;
                s.view.rack.selected.push(id);
            }
        }
    }
    Ok(if rows.len() == 1 { Value::Null } else { json!({"channels": rows.len()}) })
}

/// Takes the channels with the ids `gone` out of the project, and with them all that is theirs:
/// their notes, their places in layers, their audio clips, and what drove them (automation clips
/// and controller links).
pub(crate) fn remove_channels(s: &mut Session, gone: &[u32]) {
    remove_channel_rows(s, &gone.iter().copied().collect(), &[], &[]);
}

fn remove_channel_rows(s: &mut Session, gone: &HashSet<u32>, rows: &[usize], groups: &[Vec<usize>]) {
    let was = rows.is_empty().then(|| channel_ids(s));
    let project = s.edit();
    project.channels.retain(|c| !gone.contains(&c.id));
    if let Some(was) = was {
        project.follow_channels(&was);
    } else if groups.is_empty() {
        project.follow_removed_channels(rows, rows.iter().rev().map(std::slice::from_ref));
    } else {
        project.follow_removed_channels(rows, groups.iter().map(Vec::as_slice));
    }
    for pat in &mut project.patterns {
        pat.notes.retain(|id, _| !gone.contains(id));
    }
    for ch in &mut project.channels {
        ch.settings.layer.retain(|child| !gone.contains(child));
    }
    for clips in project.clip_lists() {
        clips.retain(|c| !matches!(c.source, ClipSource::Audio { channel } if gone.contains(&channel)));
    }
    let named = |target: &Target| match target {
        Target::ChannelVolume { channel }
        | Target::ChannelPan { channel }
        | Target::ChannelParam { channel, .. }
        | Target::ChannelPitch { channel }
        | Target::ChannelSetting { channel, .. }
        | Target::ChannelPluginParam { channel, .. } => Some(*channel),
        _ => None,
    };
    crate::routing::retarget(s, |target| named(target).is_none_or(|id| !gone.contains(&id)));
}

/// The ids of the channels in rack order, for [`loopcraft_project::Project::follow_channels`]
/// after an edit of the rack.
pub(crate) fn channel_ids(s: &Session) -> Vec<u32> {
    s.project.channels.iter().map(|c| c.id).collect()
}

fn channel_clone(s: &mut Session, p: &Value) -> Result<Value> {
    room_in_rack(s, 1)?;
    let i = index(p, "channel", s.channel)?;
    let was = channel_ids(s);
    let mut src = s.project.channels.get(i).ok_or_else(|| missing("channel", i))?.clone();
    let unkept = crate::hosting::copied(s, &mut src.plugin, "copy");
    let src_id = src.id;
    let project = s.edit();
    let new = project.add_channel(src).ok_or_else(rack_full)?;
    let new_id = project.channels.get(new).map_or(0, |c| c.id);
    for pat in &mut project.patterns {
        if let Some(notes) = pat.notes.get(&src_id).cloned() {
            pat.notes.insert(new_id, notes);
        }
    }
    // Next to its source, like the incumbent.
    let ch = project.channels.remove(new);
    project.channels.insert(i + 1, ch);
    project.follow_channels(&was);
    s.channel = i + 1;
    Ok(crate::with_warnings(json!({"channel": i + 1}), unkept.into_iter().collect()))
}

fn channel_move(s: &mut Session, p: &Value) -> Result<Value> {
    let from = index(p, "channel", s.channel)?;
    let to = need(p, "to")? as usize;
    let was = channel_ids(s);
    let project = s.edit();
    let channels = &mut project.channels;
    if from >= channels.len() {
        return Err(missing("channel", from));
    }
    let ch = channels.remove(from);
    let to = to.min(channels.len());
    channels.insert(to, ch);
    project.follow_channels(&was);
    s.channel = to;
    Ok(json!({"channel": to}))
}

fn channel_set(s: &mut Session, p: &Value) -> Result<Value> {
    let inserts = s.project.mixer.len();
    let ch = channel_mut(s, p)?;
    set_common(p, &mut ch.name, &mut ch.color, &mut ch.muted)?;
    set_f32(p, "volume", &mut ch.volume, 0.0, 1.0);
    set_f32(p, "pan", &mut ch.pan, -1.0, 1.0);
    set_f32(p, "pitch", &mut ch.pitch, -48.0, 48.0);
    if let Some(solo) = flag(p, "solo")? {
        ch.solo = solo;
    }
    if p.get("insert").is_some() {
        let i = index(p, "insert", 0)?;
        if i >= inserts {
            return Err(missing("mixer track", i));
        }
        ch.insert = i;
    }
    Ok(Value::Null)
}

fn channel_param(s: &mut Session, p: &Value) -> Result<Value> {
    set_plugin_param(&mut channel_mut(s, p)?.plugin, p)?;
    Ok(Value::Null)
}

fn channel_sample(s: &mut Session, p: &Value) -> Result<Value> {
    let path = path_of(p)?.to_string();
    let ch = channel_mut(s, p)?;
    if ch.plugin.kind == PluginKind::DrumPads {
        return crate::pads::load(s, p);
    }
    if !ch.plugin.kind.takes_sample() {
        return Err(Error::BadParam(format!("channel '{}' does not play a sample", ch.name)));
    }
    // (Another file plays as it comes: what part of the last one played is not this one's.)
    ch.plugin.let_in(&path);
    (ch.plugin.sample, ch.plugin.part) = (path, None);
    Ok(json!({"warnings": s.load_samples()}))
}

fn channel_select(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "channel")? as usize;
    let id = s.project.channels.get(i).ok_or_else(|| missing("channel", i))?.id;
    s.channel = i;
    // Focusing a channel outside the rack's selection lets the selection go.
    if !s.view.rack.selected.contains(&id) {
        s.view.rack.selected.clear();
    }
    Ok(Value::Null)
}

fn channel_step(s: &mut Session, p: &Value) -> Result<Value> {
    let step = need(p, "step")?;
    // A step outside the rack names no cell, rather than the nearest one (as `step.set`).
    if !(0.0..=4096.0).contains(&step) || step.fract() != 0.0 {
        return Err(Error::BadParam(format!("'step' must be a whole number from 0 to 4096, not {step}")));
    }
    let step = step as u32;
    let want = flag(p, "on")?;
    let notes = notes_mut(s, p)?;
    // The step is whatever step-long note starts inside its cell, however late or at whatever
    // pitch; longer piano-roll notes that start there are kept, as the row tools keep them.
    let in_cell = |n: &Note| is_step(n) && n.start / STEP == step;
    let was_on = notes.iter().any(in_cell);
    let on = want.unwrap_or(!was_on);
    if on && !was_on {
        notes.push(Note { start: step * STEP, key: ROOT_KEY, ..Note::default() });
    } else if !on {
        notes.retain(|n| !in_cell(n));
    }
    Ok(json!({"on": on}))
}

fn preview(s: &mut Session, p: &Value, on: bool) -> Result<Value> {
    let ch = index(p, "channel", s.channel)?;
    let key = num(p, "key").unwrap_or(f64::from(ROOT_KEY)).clamp(0.0, 127.0) as u8;
    let vel = num(p, "vel").unwrap_or(0.8) as f32;
    let hold = num(p, "hold").map_or(key, |hold| hold.clamp(0.0, 255.0) as u8);
    let strike = p["strike"].as_u64().unwrap_or_default();
    s.with_renderer(|r| if on { r.hold_strike(ch, key, vel, hold, strike) } else { r.strike_off(ch, hold, strike) });
    Ok(Value::Null)
}

// ---- patterns ----

fn pattern_add(s: &mut Session, p: &Value) -> Result<Value> {
    let project = s.edit();
    let i = project.patterns.len();
    let name = text(p, "name").map(str::to_string).unwrap_or_else(|| format!("Pattern {}", i + 1));
    project.patterns.push(Pattern { name, ..Pattern::default() });
    s.pattern = i;
    Ok(json!({"pattern": i}))
}

fn pattern_clone(s: &mut Session, p: &Value) -> Result<Value> {
    let mut pat = pattern_mut(s, p)?.clone();
    let project = s.edit();
    let i = project.patterns.len();
    pat.name = format!("Pattern {}", i + 1);
    project.patterns.push(pat);
    s.pattern = i;
    Ok(json!({"pattern": i}))
}

fn pattern_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let i = index(p, "pattern", s.pattern)?;
    let count = s.project.patterns.len();
    if i >= count {
        return Err(missing("pattern", i));
    }
    // Its clips go with it, and a project always has a pattern: deleting the last one empties it.
    crate::patterns::relist(s, &(0..count).filter(|kept| *kept != i).collect::<Vec<_>>());
    Ok(Value::Null)
}

fn pattern_clear(s: &mut Session, p: &Value) -> Result<Value> {
    pattern_mut(s, p)?.notes.clear();
    Ok(Value::Null)
}

fn pattern_set(s: &mut Session, p: &Value) -> Result<Value> {
    let pat = pattern_mut(s, p)?;
    set_common(p, &mut pat.name, &mut pat.color, &mut false)?;
    Ok(Value::Null)
}

fn pattern_select(s: &mut Session, p: &Value) -> Result<Value> {
    let last = s.project.patterns.len().saturating_sub(1);
    let i = match num(p, "delta") {
        Some(d) => (s.pattern as f64 + d).clamp(0.0, last as f64) as usize,
        None => need(p, "pattern")? as usize,
    };
    if i > last {
        return Err(missing("pattern", i));
    }
    s.pattern = i;
    Ok(json!({"pattern": i}))
}

// ---- notes ----

pub(crate) fn apply_note(p: &Value, n: &mut Note) -> Result<()> {
    if let Some(v) = tick(p, "start") {
        n.start = v;
    }
    if let Some(v) = tick(p, "len") {
        n.len = v.max(1);
    }
    if let Some(v) = num(p, "key") {
        n.key = v.clamp(0.0, 127.0) as u8;
    }
    set_f32(p, "vel", &mut n.vel, 0.0, 1.0);
    set_f32(p, "pan", &mut n.pan, -1.0, 1.0);
    set_f32(p, "cutoff", &mut n.cutoff, -1.0, 1.0);
    set_f32(p, "resonance", &mut n.resonance, -1.0, 1.0);
    set_f32(p, "release", &mut n.release, -1.0, 1.0);
    if let Some(on) = flag(p, "slide")? {
        n.slide = on;
    }
    if let Some(on) = flag(p, "porta")? {
        n.porta = on;
    }
    if let Some(v) = num(p, "color") {
        n.color = v.clamp(0.0, f64::from(NOTE_COLORS - 1)) as u8;
    }
    Ok(())
}

fn note_add(s: &mut Session, p: &Value) -> Result<Value> {
    need(p, "start")?;
    need(p, "key")?;
    let mut n = Note::default();
    apply_note(p, &mut n)?;
    let notes = notes_mut(s, p)?;
    notes.push(n);
    Ok(json!({"index": notes.len() - 1}))
}

fn note_at<'a>(s: &'a mut Session, p: &Value) -> Result<(&'a mut Vec<Note>, usize)> {
    let i = need_index(p, "index")?;
    let notes = notes_mut(s, p)?;
    if i < notes.len() { Ok((notes, i)) } else { Err(missing("note", i)) }
}

fn note_set(s: &mut Session, p: &Value) -> Result<Value> {
    let (notes, i) = note_at(s, p)?;
    if let Some(n) = notes.get_mut(i) {
        apply_note(p, n)?;
    }
    Ok(Value::Null)
}

fn note_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let (notes, i) = note_at(s, p)?;
    notes.remove(i);
    Ok(Value::Null)
}

fn note_clear(s: &mut Session, p: &Value) -> Result<Value> {
    notes_mut(s, p)?.clear();
    Ok(Value::Null)
}

// ---- playlist ----

/// Whether `track` takes a clip of `source`: a locked track takes only what it already holds.
pub(crate) fn fits_track(project: &Project, track: usize, source: &ClipSource) -> Result<()> {
    let locked = project.tracks.get(track).is_some_and(|t| t.locked);
    if locked && !project.clips.iter().any(|c| c.track == track && c.source == *source) {
        return Err(Error::BadParam(format!(
            "track {track} is locked to its content: unlock it (playlist.track, playlist.unlockTracks) to put something else on it"
        )));
    }
    Ok(())
}

/// The track a clip that names none goes on: the first that is not locked, plays (is not muted)
/// and holds nothing, else the first that is not locked and plays, else the first that is not
/// locked and holds nothing, else the first that is not locked (with every track locked the
/// first, and [`fits_track`] says no).
pub(crate) fn free_track(project: &Project) -> usize {
    let open = || (0..project.tracks.len()).filter(|t| !project.tracks.get(*t).is_some_and(|track| track.locked));
    let heard = || open().filter(|t| project.track_audible(*t));
    let empty = |t: &usize| !project.clips.iter().any(|c| c.track == *t);
    heard().find(empty).or_else(|| heard().next()).or_else(|| open().find(empty)).or_else(|| open().next()).unwrap_or(0)
}

pub(crate) fn playlist_add_clip(s: &mut Session, p: &Value) -> Result<Value> {
    let track = index(p, "track", 0)?;
    if track >= s.project.tracks.len() {
        return Err(missing("track", track));
    }
    let start = tick(p, "start").ok_or_else(|| Error::BadParam("'start' (ticks) is required".into()))?;
    // A clip with no length of its own is a bar of the signature where it lands.
    let bar = s.project.bars().at(start).len;
    let requested = tick(p, "len");
    let mut audio = AudioProps::default();
    let (source, natural) = if p.get("automation").is_some() {
        let i = index(p, "automation", 0)?;
        let auto = s.project.automation.get(i).ok_or_else(|| missing("automation clip", i))?;
        let end = auto.end();
        let len = auto.playback_end().max(bar);
        audio.automation_trimmed = Some(requested.is_some_and(|n| n.clamp(1, MAX_TICK) != end.max(bar)));
        audio.automation_tail = (requested.is_none() && len > end.max(bar)).then_some((end, end));
        (ClipSource::Automation { index: i }, len)
    } else if p.get("audio").is_some() {
        let i = index(p, "audio", 0)?;
        let ch = s.project.channels.get(i).filter(|c| c.plugin.kind == PluginKind::Sampler).ok_or_else(|| Error::NotFound(format!("sampler channel {i}")))?;
        let secs = s.sample(&ch.plugin.sample).map_or(0.0, |b| b.frames() as f64 / f64::from(b.sample_rate.max(1)));
        let ticks = (secs / ticks_to_secs(&s.project, 1)).ceil() as u32;
        (ClipSource::Audio { channel: ch.id }, if ticks == 0 { bar } else { ticks })
    } else {
        let i = index(p, "pattern", s.pattern)?;
        if i >= s.project.patterns.len() {
            return Err(missing("pattern", i));
        }
        (ClipSource::Pattern { index: i }, s.project.pattern_len(i))
    };
    fits_track(&s.project, track, &source)?;
    let len = requested.unwrap_or(natural).clamp(1, MAX_TICK);
    let clips = &mut s.edit().clips;
    clips.push(Clip { track, start, len, offset: 0, source, muted: false, group: 0, audio });
    Ok(json!({"clip": clips.len() - 1}))
}

/// The undo snapshot shared by earlier updates to this drag.
pub(crate) fn drag_start<'a>(s: &'a Session, command: &str, p: &Value) -> Option<&'a std::sync::Arc<Project>> {
    let key = text(p, "drag")?;
    if s.last_drag.as_deref()?.split_once(':')? != (command, key) {
        return None;
    }
    s.undo.last().map(|(start, ..)| start)
}

fn playlist_set_clip(s: &mut Session, p: &Value) -> Result<Value> {
    if p.get("clips").is_some() {
        return set_clip_lengths(s, p);
    }
    let i = p.get("clip").and_then(whole_valued).ok_or_else(|| Error::BadParam("'clip' must be a non-negative integer".into()))?;
    let mut clip = s.project.clips.get(i).cloned().ok_or_else(|| missing("clip", i))?;
    let track = index(p, "track", clip.track)?;
    if track >= s.project.tracks.len() {
        return Err(missing("track", track));
    }
    if let Some(value) = p.get("pattern") {
        let pattern = whole_valued(value).ok_or_else(|| Error::BadParam("'pattern' must be a non-negative integer".into()))?;
        if pattern >= s.project.patterns.len() {
            return Err(missing("pattern", pattern));
        }
        if !matches!(clip.source, ClipSource::Pattern { .. }) || clip.audio.frozen != 0 {
            return Err(Error::BadParam(format!("clip {i} must be an unfrozen pattern clip")));
        }
        let preserve = match p.get("preserveTrim") {
            None => false,
            Some(v) => v.as_bool().ok_or_else(|| Error::BadParam("'preserveTrim' must be a boolean".into()))?,
        };
        clip.source = ClipSource::Pattern { index: pattern };
        if !preserve {
            clip.offset = 0;
            clip.len = s.project.pattern_len(pattern).clamp(1, MAX_TICK);
        }
    } else if p.get("preserveTrim").is_some() {
        return Err(Error::BadParam("'preserveTrim' requires a pattern".into()));
    }
    if track != clip.track || p.get("pattern").is_some() {
        fits_track(&s.project, track, &clip.source)?;
    }
    // Compare a resize with the bounds it started from, including when it returns to that edge.
    let original = drag_start(s, "playlist.setClip", p).unwrap_or(&s.project).clips.get(i).map(|c| (c.len, c.offset, c.audio));
    let (original_len, original_offset, audio) = original.unwrap_or((clip.len, clip.offset, clip.audio));
    clip.track = track;
    if let Some(v) = tick(p, "start") {
        clip.start = v;
    }
    if let Some(v) = tick(p, "offset") {
        clip.offset = v;
    }
    if let Some(whole) = p.get("untrimmed") {
        clip.audio.untrimmed = untrimmed(whole, &clip)?;
    }
    if let Some(v) = tick(p, "len") {
        // An offset or a whole play given with it says what the clip plays: it is taken as it is.
        let as_given = p.get("offset").is_some() || p.get("untrimmed").is_some();
        clip = if as_given { Clip { len: v.max(1), ..clip } } else { s.trim_end(&clip, clip.start.saturating_add(v), 1) };
        if matches!(clip.source, ClipSource::Automation { .. }) {
            let restored = (clip.len, clip.offset) == (original_len, original_offset);
            clip.audio.automation_trimmed = if restored { audio.automation_trimmed } else { Some(true) };
            clip.audio.automation_tail = if restored { audio.automation_tail } else { None };
        }
    }
    if let Some(m) = flag(p, "muted")? {
        clip.muted = m;
    }
    *s.edit().clips.get_mut(i).ok_or_else(|| missing("clip", i))? = clip;
    Ok(Value::Null)
}

fn untrimmed(value: &Value, clip: &Clip) -> Result<Option<Untrimmed>> {
    let whole: Option<Untrimmed> = serde_json::from_value(value.clone()).map_err(|e| Error::BadParam(format!("'untrimmed': {e}")))?;
    if whole.is_some() && !clip.plays_backwards() {
        return Err(Error::BadParam("'untrimmed' is for reversed audio clips".into()));
    }
    if whole.is_some_and(|whole| !whole.in_range()) {
        return Err(Error::BadParam("'untrimmed' is out of range".into()));
    }
    Ok(whole)
}

/// `playlist.setClip` on `clips` (and the groups they are in): each one's length changes by
/// `dlen`, and a shortening stops at `least` (1 when omitted), or at the clip's own length when it
/// is already shorter. One command for every clip, so one undo step.
fn set_clip_lengths(s: &mut Session, p: &Value) -> Result<Value> {
    let list = crate::arrange::clip_list(s, p)?;
    let (by, least) = (delta(p, "dlen"), i64::from(tick(p, "least").unwrap_or(1).max(1)));
    for i in list {
        let Some(clip) = s.project.clips.get(i) else { continue };
        let len = i64::from(clip.len);
        let len = len.saturating_add(by).max(least.min(len)).clamp(1, i64::from(MAX_TICK)) as u32;
        let cut = s.trim_end(clip, clip.start.saturating_add(len), 1);
        if let Some(clip) = s.edit().clips.get_mut(i) {
            *clip = cut;
        }
    }
    Ok(Value::Null)
}

fn playlist_remove_clip(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "clip")? as usize;
    let clips = &mut s.edit().clips;
    if i >= clips.len() {
        return Err(missing("clip", i));
    }
    clips.remove(i);
    Ok(Value::Null)
}

fn playlist_track(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "track")? as usize;
    // `insert: null` unlinks the track; a number links it to that mixer track.
    let link = match p.get("insert") {
        Some(Value::Null) => Some(None),
        Some(_) => match index(p, "insert", 0)? {
            at if at < s.project.mixer.len() => Some(Some(at)),
            at => return Err(missing("mixer track", at)),
        },
        None => None,
    };
    let Track { name, color, muted, locked, height, insert, .. } = s.edit().tracks.get_mut(i).ok_or_else(|| missing("track", i))?;
    set_common(p, name, color, muted)?;
    if let Some(lock) = flag(p, "locked")? {
        *locked = lock;
    }
    if let Some(tall) = track_height(p)? {
        *height = tall;
    }
    if let Some(link) = link {
        *insert = link;
    }
    // A mute set by hand ends a solo: the soloed track no longer plays through its group's mute.
    if p.get("muted").is_some() {
        for track in &mut s.edit().tracks {
            track.soloed = false;
        }
    }
    Ok(Value::Null)
}

/// The `height` a command is given for a track, in points and held to [`TRACK_HEIGHT`].
fn track_height(p: &Value) -> Result<Option<f32>> {
    let Some(tall) = p.get("height") else { return Ok(None) };
    let points = serde_json::from_value::<loopcraft_project::Height>(tall.clone()).ok().and_then(|h| h.points()).filter(|h| h.is_finite());
    let bad = || Error::BadParam(format!("height {tall} is neither points nor small, normal or large"));
    points.map(|h| Some(h.clamp(TRACK_HEIGHT.0, TRACK_HEIGHT.1))).ok_or_else(bad)
}

/// What a notch of Alt+wheel adds to a track's height, in points.
const HEIGHT_NOTCH: f32 = 6.0;

fn playlist_track_height(s: &mut Session, p: &Value) -> Result<Value> {
    let tall = track_height(p)?;
    let notches = match p.get("notches") {
        None => None,
        Some(n) => Some(n.as_f64().filter(|n| n.is_finite()).ok_or_else(|| Error::BadParam(format!("notches {n} is not a number")))?.trunc() as f32),
    };
    if tall.is_none() && notches.is_none() {
        return Err(Error::BadParam("'height' or 'notches' is required".into()));
    }
    // A turn's notches count from each track's own height, which under the turn's drag key is the
    // height the turn found it at.
    let to = |own: f32| (tall.unwrap_or(own) + HEIGHT_NOTCH * notches.unwrap_or(0.0)).clamp(TRACK_HEIGHT.0, TRACK_HEIGHT.1);
    let tracks = &mut s.edit().tracks;
    if p.get("track").is_some() {
        let i = need(p, "track")? as usize;
        let track = tracks.get_mut(i).ok_or_else(|| missing("track", i))?;
        track.height = to(track.height);
        return Ok(json!({"height": track.height}));
    }
    tracks.iter_mut().for_each(|track| track.height = to(track.height));
    match (tall, notches) {
        // Every track at one height.
        (Some(tall), None) => Ok(json!({"height": tall})),
        _ => Ok(json!({"heights": tracks.iter().map(|track| track.height).collect::<Vec<_>>()})),
    }
}

// ---- mixer ----

/// The mixer tracks `p` names: `insert` (the selected one when omitted) and every one in
/// `inserts`, ascending and each once. All of them must be there.
fn insert_list(s: &Session, p: &Value) -> Result<Vec<usize>> {
    let more = match p.get("inserts") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(list)) => {
            list.iter().map(whole).collect::<Option<_>>().ok_or_else(|| Error::BadParam("'inserts' must be mixer track indexes".into()))?
        }
        Some(_) => return Err(Error::BadParam("'inserts' must be a list of mixer track indexes".into())),
    };
    let mut list: Vec<usize> = more.into_iter().chain([index(p, "insert", s.insert)?]).collect();
    list.sort_unstable();
    list.dedup();
    match list.iter().find(|i| **i >= s.project.mixer.len()) {
        Some(&i) => Err(missing("mixer track", i)),
        None => Ok(list),
    }
}

fn mixer_set(s: &mut Session, p: &Value) -> Result<Value> {
    // Several tracks in one command: the renderer takes them all at once, and undo restores them together.
    for i in insert_list(s, p)? {
        let ins = insert_mut(s, &json!({"insert": i}))?;
        set_common(p, &mut ins.name, &mut ins.color, &mut ins.muted)?;
        set_f32(p, "volume", &mut ins.volume, 0.0, 2.0);
        set_f32(p, "pan", &mut ins.pan, -1.0, 1.0);
        set_f32(p, "width", &mut ins.width, 0.0, 2.0);
        if let Some(solo) = flag(p, "solo")? {
            ins.solo = solo;
        }
        if let Some(invert) = flag(p, "invert")? {
            ins.invert = invert;
        }
        if let Some(swap) = flag(p, "swap")? {
            ins.swap = swap;
        }
        if let Some(bypass) = flag(p, "bypass")? {
            ins.bypass = bypass;
        }
    }
    Ok(Value::Null)
}

fn mixer_select(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need(p, "insert")? as usize;
    let list = insert_list(s, p)?;
    s.insert = i;
    s.together = if list.len() > 1 { list } else { Vec::new() };
    Ok(Value::Null)
}

pub use loopcraft_project::MAX_EFFECTS;

fn mixer_add_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let kind = plugin_kind(p, false)?;
    let mut plugin = Plugin::new(kind);
    if let Some(preset) = text(p, "preset") {
        crate::presets::load(&mut plugin, preset, s.grants())?;
    }
    let effects = &mut insert_mut(s, p)?.effects;
    if effects.len() >= MAX_EFFECTS {
        return Err(Error::BadParam(format!("a mixer track holds at most {MAX_EFFECTS} effects")));
    }
    effects.push(EffectSlot { plugin: plugin.clone(), ..EffectSlot::default() });
    let slot = effects.len() - 1;
    Ok(json!({"slot": slot, "warnings": s.load_added(&plugin)}))
}

fn slot_index(p: &Value, len: usize) -> Result<usize> {
    let i = need_index(p, "slot")?;
    if i < len { Ok(i) } else { Err(missing("effect slot", i)) }
}

fn mixer_remove_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let effects = &mut insert_mut(s, p)?.effects;
    let gone = slot_index(p, effects.len())?;
    effects.remove(gone);
    // What named the effect goes with it; what named a later one follows that one up.
    crate::routing::reslot(s, index(p, "insert", s.insert)?, |slot| match slot.cmp(&gone) {
        std::cmp::Ordering::Less => Some(slot),
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(slot - 1),
    });
    Ok(Value::Null)
}

fn mixer_effect(s: &mut Session, p: &Value) -> Result<Value> {
    let effects = &mut insert_mut(s, p)?.effects;
    let i = slot_index(p, effects.len())?;
    let Some(slot) = effects.get_mut(i) else { return Err(missing("effect slot", i)) };
    let sample = match p.get("sample") {
        None => None,
        Some(_) if !slot.plugin.kind.takes_file() => return Err(Error::BadParam(format!("the {} plays no file", slot.plugin.kind.label()))),
        Some(path) => Some(
            path.as_str()
                .filter(|path| path.len() <= loopcraft_project::MAX_PATH)
                .ok_or_else(|| Error::BadParam("'sample' must be a file path (empty for none)".into()))?,
        ),
    };
    if let Some(e) = flag(p, "enabled")? {
        slot.enabled = e;
    }
    set_f32(p, "mix", &mut slot.mix, 0.0, 1.0);
    if let Some(smart) = flag(p, "smart_disable")? {
        slot.smart_disable = smart;
    }
    if p.get("param").is_some() {
        set_plugin_param(&mut slot.plugin, p)?;
    }
    let Some(path) = sample else { return Ok(Value::Null) };
    slot.plugin.sample = path.to_string();
    slot.plugin.let_in(path);
    let given = [slot.plugin.clone()];
    Ok(json!({"warnings": s.load_impulses(&given)}))
}

// ---- view ----

pub(crate) fn toggle(s: &mut Session, p: &Value, pick: fn(&mut View) -> &mut bool) -> Result<Value> {
    let open = pick(&mut s.view);
    *open = flag(p, "open")?.unwrap_or(!*open);
    Ok(json!({"open": *open}))
}

// ---- more file commands ----

fn file_new_from_template(s: &mut Session, p: &Value) -> Result<Value> {
    // What loading one of the user's had to say, as opening a project says it.
    let said = |warnings: Vec<String>| if warnings.is_empty() { Value::Null } else { json!({"warnings": warnings}) };
    let name = text(p, "template").unwrap_or("empty");
    // A template of the user's, as File ▸ New from template lists them: whatever its name, never a built-in one.
    if flag(p, "own")? == Some(true) {
        let project = crate::bounce::own_template(name, s.grants())?.ok_or_else(|| {
            let yours = crate::bounce::templates(s.grants());
            Error::NotFound(format!("template of yours '{name}' (yours are: {})", if yours.is_empty() { "none".into() } else { yours.join(", ") }))
        })?;
        return Ok(said(s.replace_project(project, None)?));
    }
    let project = match name {
        "basic" => prefs::new_project(),
        "empty" => Project { channels: Vec::new(), ..prefs::new_project() },
        // One of the user's own wins over a starter of the same name, where it may be read.
        other => match (crate::bounce::template(other, s.grants()), templates::find(other)) {
            (Ok(Some(own)), _) => own,
            (_, Some(starter)) => {
                templates::start(s, starter)?;
                return Ok(Value::Null);
            }
            (Err(refused), None) => return Err(refused),
            (Ok(None), None) => {
                return Err(Error::NotFound(format!("template '{other}' (there are: {})", templates::names(s.grants()).join(", "))));
            }
        },
    };
    Ok(said(s.replace_project(project, None)?))
}

/// `song.loopproj` → `song_2.loopproj` → `song_3.loopproj`.
fn file_save_new_version(s: &mut Session, _: &Value) -> Result<Value> {
    let path = s.path.clone().ok_or_else(|| Error::BadParam("save the project once before saving a new version".into()))?;
    s.may_write(&path)?;
    let path = std::path::Path::new(&path);
    let stem = path.file_stem().and_then(|s| s.to_str()).ok_or_else(|| Error::BadParam("the project path needs a file name".into()))?;
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or(PROJECT_EXTENSION);
    let (base, version) = match stem.rsplit_once('_') {
        Some((base, n)) if n.parse::<u32>().is_ok() => (base, n.parse::<u32>().unwrap_or(1)),
        _ => (stem, 1),
    };
    // A new version takes the next free number and never writes over another version.
    let json = project_bytes(s)?;
    for n in (version..u32::MAX).map(|n| n + 1) {
        let next = path.with_file_name(format!("{base}_{n}.{ext}"));
        if !crate::recording::is_free(&next) {
            continue;
        }
        let next = s.destination(next)?;
        match next.write_new(&json) {
            Ok(()) => return Ok(finish_save(s, next.path().to_string_lossy().into_owned(), json!({"backup": null}))),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(next.failed(e)),
        }
    }
    Err(Error::BadParam("no version number is free".into()))
}

fn file_revert(s: &mut Session, _: &Value) -> Result<Value> {
    let path = s.path.clone().ok_or_else(|| Error::BadParam("the project was never saved".into()))?;
    let routes = s.saved_input_routes();
    let out = file_open(s, &json!({"path": path}))?;
    s.rebind_input_routes(routes);
    Ok(out)
}

// ---- more pattern commands ----

/// Rewrites the pattern clips of every arrangement after patterns moved: `map(old index) -> new index`.
fn remap_clips(project: &mut Project, map: impl Fn(usize) -> usize) {
    for clip in project.clip_lists().flatten() {
        if let ClipSource::Pattern { index } = &mut clip.source {
            *index = map(*index);
        }
    }
}

/// Selects the first pattern without notes (`next`: after the selected one), or makes a new one when there is none.
fn pattern_empty(s: &mut Session, p: &Value, next: bool) -> Result<Value> {
    let from = if next { s.pattern + 1 } else { 0 };
    match s.project.patterns.iter().skip(from).position(|pat| pat.notes.values().all(Vec::is_empty)) {
        Some(found) => {
            let i = from + found;
            s.pattern = i;
            Ok(json!({"pattern": i}))
        }
        None => pattern_add(s, p),
    }
}

fn pattern_insert(s: &mut Session, p: &Value) -> Result<Value> {
    let i = index(p, "pattern", s.pattern)?;
    let project = s.edit();
    if i > project.patterns.len() {
        return Err(missing("pattern", i));
    }
    project.patterns.insert(i, Pattern { name: format!("Pattern {}", project.patterns.len() + 1), ..Pattern::default() });
    let shift = |old: usize| if old >= i { old + 1 } else { old };
    remap_clips(project, shift);
    crate::patterns::follow_patterns(s, |old| Some(shift(old)));
    s.pattern = i;
    Ok(json!({"pattern": i}))
}

fn pattern_move(s: &mut Session, p: &Value, up: bool) -> Result<Value> {
    let i = index(p, "pattern", s.pattern)?;
    let project = s.edit();
    let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < project.patterns.len()) };
    let Some(j) = j.filter(|_| i < project.patterns.len()) else { return Err(Error::BadParam("the pattern is already at that end of the list".into())) };
    project.patterns.swap(i, j);
    let swap = |old: usize| {
        if old == i {
            j
        } else if old == j {
            i
        } else {
            old
        }
    };
    remap_clips(project, swap);
    s.view.arrange.pattern_picks = None;
    crate::patterns::follow_patterns(s, |old| Some(swap(old)));
    s.pattern = j;
    Ok(json!({"pattern": j}))
}

/// Transposes the addressed pattern, or each of `patterns` once, in one undo step.
fn pattern_transpose(s: &mut Session, p: &Value) -> Result<Value> {
    let semitones = need(p, "semitones")?.clamp(-127.0, 127.0) as i32;
    let picked = match index_set(p, "patterns", "pattern", s.project.patterns.len())? {
        Some(list) if list.is_empty() => return Err(Error::BadParam("'patterns' names no pattern".into())),
        Some(list) => list,
        None => vec![index(p, "pattern", s.pattern)?],
    };
    let patterns = &mut s.edit().patterns;
    for i in picked {
        for n in patterns.get_mut(i).ok_or_else(|| missing("pattern", i))?.notes.values_mut().flatten() {
            n.key = (i32::from(n.key) + semitones).clamp(0, 127) as u8;
        }
    }
    Ok(Value::Null)
}

fn pattern_random_color(s: &mut Session, p: &Value) -> Result<Value> {
    const PALETTE: [Rgb; 10] = [
        [88, 150, 118],
        [84, 132, 178],
        [142, 108, 170],
        [190, 128, 78],
        [176, 92, 104],
        [72, 148, 156],
        [170, 160, 84],
        [120, 120, 190],
        [186, 110, 150],
        [110, 160, 90],
    ];
    // No random source needed: the revision counter differs on every call.
    let pick = (s.revision.wrapping_mul(2_654_435_761) >> 7) as usize % PALETTE.len();
    let pat = pattern_mut(s, p)?;
    pat.color = PALETTE.iter().copied().cycle().skip(pick).find(|c| *c != pat.color).unwrap_or(pat.color);
    Ok(Value::Null)
}

/// One new pattern per channel that has notes; playlist clips of the original are left alone.
fn pattern_split(s: &mut Session, p: &Value) -> Result<Value> {
    let source = pattern_mut(s, p)?.clone();
    let project = s.edit();
    let mut made = Vec::new();
    for (id, notes) in source.notes.iter().filter(|(_, notes)| !notes.is_empty()) {
        let name = project.channels.iter().find(|c| c.id == *id).map_or_else(|| source.name.clone(), |c| format!("{} - {}", source.name, c.name));
        project.patterns.push(Pattern { name, color: source.color, notes: [(*id, notes.clone())].into_iter().collect(), bars: source.bars });
        made.push(project.patterns.len() - 1);
    }
    Ok(json!({"patterns": made}))
}

fn playlist_reset_empty(s: &mut Session, _: &Value) -> Result<Value> {
    let used: Vec<usize> = s.project.clips.iter().map(|c| c.track).collect();
    for (i, track) in s.edit().tracks.iter_mut().enumerate() {
        // (It stays in its group: one with tracks on either side would come apart.)
        if !used.contains(&i) {
            *track = Track { group: track.group, ..Track::default() };
        }
    }
    Ok(Value::Null)
}

// ---- editing several notes ----

/// `key` as sorted, distinct indexes of `what` below `len`; `None` when omitted.
fn index_set(p: &Value, key: &str, what: &str, len: usize) -> Result<Option<Vec<usize>>> {
    let Some(list) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let mut out = list
        .as_array()
        .ok_or_else(|| Error::BadParam(format!("'{key}' must be a list of {what} indexes")))?
        .iter()
        .map(|v| whole(v).filter(|i| *i < len).ok_or_else(|| Error::NotFound(format!("{what} {v}"))))
        .collect::<Result<Vec<_>>>()?;
    out.sort_unstable();
    out.dedup();
    Ok(Some(out))
}

/// `indexes` as sorted, distinct note indexes below `len`; every note when omitted.
pub(crate) fn note_indexes(p: &Value, len: usize) -> Result<Vec<usize>> {
    Ok(index_set(p, "indexes", "note", len)?.unwrap_or_else(|| (0..len).collect()))
}

fn note_edit(s: &mut Session, p: &Value) -> Result<Value> {
    let (dstart, dkey, dlen) = (delta(p, "dstart"), delta(p, "dkey"), delta(p, "dlen"));
    let grid = num(p, "quantize").map(|g| g.clamp(1.0, crate::pianoroll::MAX_GRID) as i64);
    // A resize by a grid keeps every note at least a grid cell long.
    let shortest = num(p, "shortest").map_or(1, |t| t.clamp(1.0, f64::from(MAX_TICK)) as i64);
    let notes = notes_mut(s, p)?;
    for i in note_indexes(p, notes.len())? {
        let Some(n) = notes.get_mut(i) else { continue };
        let mut start = (i64::from(n.start) + dstart).clamp(0, i64::from(MAX_TICK));
        if let Some(grid) = grid {
            start = ((start + grid / 2) / grid * grid).min(i64::from(MAX_TICK));
        }
        n.start = start as u32;
        n.key = (i64::from(n.key) + dkey).clamp(0, 127) as u8;
        n.len = (i64::from(n.len) + dlen).clamp(shortest, i64::from(MAX_TICK)) as u32;
        set_f32(p, "vel", &mut n.vel, 0.0, 1.0);
    }
    Ok(Value::Null)
}

fn note_remove_many(s: &mut Session, p: &Value) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let doomed = note_indexes(p, notes.len())?;
    let mut i = 0;
    notes.retain(|_| {
        i += 1;
        doomed.binary_search(&(i - 1)).is_err()
    });
    Ok(json!({"removed": doomed.len()}))
}

/// The extra notes of exact stacks, by index: every note with the key, start and length of an
/// earlier one, so the first of each stack stays out. Reads only.
fn note_stacked(s: &mut Session, p: &Value) -> Result<Value> {
    let (ch, pat) = (index(p, "channel", s.channel)?, index(p, "pattern", s.pattern)?);
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    let notes = s.project.patterns.get(pat).ok_or_else(|| missing("pattern", pat))?.notes.get(&id);
    let mut seen = std::collections::HashSet::new();
    let extra: Vec<usize> = notes.into_iter().flatten().enumerate().filter(|(_, n)| !seen.insert((n.key, n.start, n.len))).map(|(i, _)| i).collect();
    Ok(json!({"indexes": extra}))
}

fn note_duplicate(s: &mut Session, p: &Value) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let picked: Vec<Note> = note_indexes(p, notes.len())?.into_iter().filter_map(|i| notes.get(i).cloned()).collect();
    let (first, last) = picked.iter().fold((u32::MAX, 0), |(a, b), n| (a.min(n.start), b.max(n.start.saturating_add(n.len))));
    // By default the copy follows the original, on the step grid.
    let offset = tick(p, "offset").unwrap_or_else(|| last.saturating_sub(first).div_ceil(STEP).max(1).saturating_mul(STEP));
    let from = notes.len();
    notes.extend(picked.into_iter().map(|n| Note { start: n.start.saturating_add(offset).min(MAX_TICK), ..n }));
    Ok(json!({"indexes": (from..notes.len()).collect::<Vec<_>>()}))
}

fn copy_notes(s: &mut Session, p: &Value, cut: bool) -> Result<Value> {
    let notes = notes_mut(s, p)?;
    let picked: Vec<Note> = note_indexes(p, notes.len())?.into_iter().filter_map(|i| notes.get(i).cloned()).collect();
    let count = picked.len();
    if cut {
        note_remove_many(s, p)?;
    }
    s.clipboard = picked;
    Ok(json!({"copied": count}))
}

fn paste_notes(s: &mut Session, p: &Value) -> Result<Value> {
    let clip = s.clipboard.clone();
    let first = clip.iter().map(|n| n.start).min().unwrap_or(0);
    let at = tick(p, "start").unwrap_or(first);
    let notes = notes_mut(s, p)?;
    let from = notes.len();
    notes.extend(clip.into_iter().map(|n| Note { start: (n.start - first).saturating_add(at).min(MAX_TICK), ..n }));
    Ok(json!({"indexes": (from..notes.len()).collect::<Vec<_>>()}))
}

/// Pastes the notes pattern `from` holds for the channel into the pattern given (the selected
/// one), its start at `start`: what a pattern dropped on the piano roll does.
fn paste_pattern(s: &mut Session, p: &Value) -> Result<Value> {
    let from = p.get("from").and_then(whole).ok_or_else(|| Error::BadParam("'from' (a pattern index) is required".into()))?;
    let ch = index(p, "channel", s.channel)?;
    let id = s.project.channels.get(ch).ok_or_else(|| missing("channel", ch))?.id;
    let source = s.project.patterns.get(from).ok_or_else(|| missing("pattern", from))?;
    let picked = source.notes.get(&id).cloned().unwrap_or_default();
    if picked.is_empty() {
        return Err(Error::NotFound(format!("notes for channel {ch} in pattern {from}")));
    }
    let at = tick(p, "start").unwrap_or(0);
    let notes = notes_mut(s, p)?;
    let first = notes.len();
    notes.extend(picked.into_iter().map(|n| Note { start: n.start.saturating_add(at).min(MAX_TICK), ..n }));
    Ok(json!({"indexes": (first..notes.len()).collect::<Vec<_>>()}))
}

// ---- automation ----

pub(crate) fn points_of(p: &Value) -> Result<Vec<AutoPoint>> {
    let bad = || Error::BadParam("'points' must be a list of [tick, value] pairs".into());
    let mut points = p
        .get("points")
        .and_then(Value::as_array)
        .ok_or_else(bad)?
        .iter()
        .map(|pair| match (pair.get(0).and_then(Value::as_f64), pair.get(1).and_then(Value::as_f64)) {
            (Some(tick), Some(value)) => Ok(AutoPoint::at(tick.clamp(0.0, f64::from(MAX_TICK)) as u32, (value as f32).clamp(0.0, 1.0))),
            _ => Err(bad()),
        })
        .collect::<Result<Vec<_>>>()?;
    points.sort_by_key(|pt| pt.tick);
    Ok(points)
}

fn automation_mut<'a>(s: &'a mut Session, p: &Value) -> Result<&'a mut AutomationClip> {
    let i = need_index(p, "automation")?;
    s.edit().automation.get_mut(i).ok_or_else(|| missing("automation clip", i))
}

/// What `target` is called, and where it stands on its curve scale (0–1) for the targets a new
/// clip starts at the standing of (the levels and pans of channels and mixer tracks and the effect
/// settings start at 0.8 instead, as they always did); an error when the project has no such thing.
/// An installed plugin's parameter is checked against `hosts`, the copies loaded for `project`.
pub(crate) fn describe_target(project: &Project, hosts: &loopcraft_audio::Hosts, target: &Target) -> Result<(String, Option<f32>)> {
    let channel = |id: u32| project.channels.iter().find(|c| c.id == id).ok_or_else(|| Error::NotFound(format!("channel id {id}")));
    let param_of = |kind: PluginKind, param: usize| kind.params().get(param).ok_or_else(|| missing("parameter", param));
    let insert_name = |i: usize| {
        project
            .mixer
            .get(i)
            .map(|m| if m.name.is_empty() { if i == 0 { "Master".to_string() } else { format!("Insert {i}") } } else { m.name.clone() })
            .ok_or_else(|| missing("mixer track", i))
    };
    let slot = |i: usize, sl: usize| project.mixer.get(i).and_then(|m| m.effects.get(sl)).ok_or_else(|| missing("effect slot", sl));
    let standing = project.automation_level(target);
    // A parameter of an installed plugin: named and checked by what its loaded copy says it has
    // (none at all, for one that lists none), and a new clip starts at its default. A plugin no
    // copy of which is loaded (not yet, or it would not load) is taken at its word.
    let plugin_param = |plugin: &Plugin, id: u32| -> Result<(String, Option<f32>)> {
        let hosted = plugin.hosted.as_deref().ok_or_else(|| Error::BadParam("only an installed plugin has parameters named by id".into()))?;
        let Some(params) = hosts.params_of(hosted) else {
            return Ok((format!("{} parameter {id}", hosted.name), None));
        };
        let param = params.iter().find(|param| param.id == id).ok_or_else(|| missing("parameter", id as usize))?;
        if !param.automatable {
            return Err(Error::BadParam(format!("{} '{}' cannot be automated", hosted.name, param.name)));
        }
        // As the plugin's own 0..1 puts it, which a curve hands it as it is.
        let default = if param.normal_default.is_finite() { param.normal_default.clamp(0.0, 1.0) as f32 } else { 0.0 };
        Ok((format!("{} {}", hosted.name, param.name), Some(default)))
    };
    Ok(match target {
        Target::ChannelVolume { channel: id } => (format!("{} volume", channel(*id)?.name), standing),
        Target::ChannelPan { channel: id } => (format!("{} pan", channel(*id)?.name), standing),
        Target::InsertVolume { insert } => (format!("{} volume", insert_name(*insert)?), standing),
        Target::InsertPan { insert } => (format!("{} pan", insert_name(*insert)?), standing),
        Target::EffectMix { insert, slot: sl } => (format!("{} mix", slot(*insert, *sl)?.plugin.kind.label()), standing),
        Target::EffectParam { insert, slot: sl, param } => {
            let kind = slot(*insert, *sl)?.plugin.kind;
            (format!("{} {}", kind.label(), param_of(kind, *param)?.name), standing)
        }
        Target::ChannelParam { channel: id, param } => {
            let ch = channel(*id)?;
            (format!("{} {}", ch.name, param_of(ch.plugin.kind, *param)?.name), standing)
        }
        Target::Tempo => ("Tempo".to_string(), standing),
        Target::SendLevel { insert, to } => {
            let from = insert_name(*insert)?;
            let send =
                project.mixer.get(*insert).and_then(|m| m.sends.iter().find(|send| send.to == *to)).ok_or_else(|| missing("send to mixer track", *to))?;
            (format!("{from} {} to {}", if send.sidechain { "sidechain" } else { "send" }, insert_name(*to)?), standing)
        }
        Target::EffectEnabled { insert, slot: sl } => (format!("{} on/off", slot(*insert, *sl)?.plugin.kind.label()), standing),
        Target::ChannelPitch { channel: id } => (format!("{} pitch", channel(*id)?.name), standing),
        Target::ChannelPluginParam { channel: ch, id } => plugin_param(&channel(*ch)?.plugin, *id)?,
        Target::EffectPluginParam { insert, slot: sl, id } => plugin_param(&slot(*insert, *sl)?.plugin, *id)?,
        Target::ChannelSetting { channel: id, setting } => {
            let field = ChannelSettings::FIELDS.get(*setting).ok_or_else(|| missing("channel setting", *setting))?;
            if field.whole {
                return Err(Error::BadParam(format!("'{}' is a count or a choice: only the settings that are an amount can be driven", field.desc.id)));
            }
            (format!("{} {}", channel(*id)?.name, field.desc.name), standing)
        }
    })
}

/// [`describe_target`] against the copies `s` has loaded.
pub(crate) fn describe(s: &Session, target: &Target) -> Result<(String, Option<f32>)> {
    describe_target(&s.project, &s.with_renderer(|r| r.hosts()), target)
}

/// The target a command names in `target`. A channel setting may go by its id (`porta`).
pub(crate) fn parse_target(p: &Value) -> Result<Target> {
    let mut target = p.get("target").cloned().unwrap_or(Value::Null);
    if let Some(id) = target.get("setting").and_then(Value::as_str)
        && let Some(index) = ChannelSettings::FIELDS.iter().position(|f| f.desc.id == id)
    {
        target["setting"] = json!(index);
    }
    // (A file from before sends were named by where they go is read by `Project::sanitise`; a command is told.)
    if target.get("send").is_some() && target.get("to").is_none() {
        return Err(Error::BadParam("'target': a send is named by the mixer track it goes to ('to'), not by its place ('send')".into()));
    }
    serde_json::from_value(target).map_err(|e| Error::BadParam(format!("'target': {e}")))
}

pub(crate) fn automation_add(s: &mut Session, p: &Value) -> Result<Value> {
    let target = parse_target(p)?;
    // The clip's name, and the level a new one lies at: where the control stands now, so that
    // making the clip changes nothing yet.
    let (described, level) = describe(s, &target)?;
    let project = &s.project;
    let level = level.unwrap_or(0.8);
    // The song in whole bars, four at least.
    let bars = project.bars();
    let bars = bars.ceil(project.song_len()).max(bars.bar_tick(4)).min(MAX_TICK);
    let points = if p.get("points").is_some() { points_of(p)? } else { [0, bars].map(|tick| AutoPoint::at(tick, level.clamp(0.0, 1.0))).to_vec() };
    let name = text(p, "name").map_or(described, |n| n.chars().take(64).collect());
    let project = s.edit();
    project.automation.push(AutomationClip { name, target, points, ..AutomationClip::default() });
    let i = project.automation.len() - 1;
    let mut out = json!({"automation": i});
    if flag(p, "place")? == Some(true) {
        let track = free_track(project);
        out["clip"] = playlist_add_clip(s, &json!({"automation": i, "track": track, "start": 0}))?["clip"].clone();
    }
    Ok(out)
}

fn automation_points(s: &mut Session, p: &Value) -> Result<Value> {
    let points = points_of(p)?;
    // Replacing the whole curve can set a constant over the existing song span.
    automation_mut(s, p)?.points = points;
    Ok(Value::Null)
}

/// Insert after any other points on this tick. The tempo lane always inserts
/// inside an existing placement, whereas Draw can also extend the curve.
pub(crate) fn insert_point(points: &mut Vec<AutoPoint>, tick: u32, value: f32) -> usize {
    let tick = tick.min(MAX_TICK);
    let at = points.partition_point(|n| n.tick <= tick);
    points.insert(at, AutoPoint::at(tick, value.clamp(0.0, 1.0)));
    at
}

fn automation_point(s: &mut Session, p: &Value) -> Result<Value> {
    // A double-click takes back the entire first click, including any placement
    // lengths it changed. The matching drag key folds both clicks into no step.
    if flag(p, "cancel")? == Some(true) {
        if let Some(start) = drag_start(s, "automation.point", p) {
            s.project = start.clone();
        }
        return Ok(Value::Null);
    }
    let (tick, value) = (need(p, "tick")?.clamp(0.0, f64::from(MAX_TICK)) as u32, (need(p, "value")? as f32).clamp(0.0, 1.0));
    let slide = flag(p, "slide")?.unwrap_or(s.view.automation.slide);
    let automation = need_index(p, "automation")?;
    let moving = p.get("index").filter(|v| !v.is_null());
    let project = s.edit();
    let auto = project.automation.get_mut(automation).ok_or_else(|| missing("automation clip", automation))?;
    let old_end = auto.end();
    let points = &mut auto.points;
    let i = match moving {
        Some(v) => {
            let i = whole(v).filter(|i| *i < points.len()).ok_or_else(|| Error::NotFound(format!("point {v}")))?;
            // A moved point stays between its neighbours, so indexes stay put during a drag. Sliding,
            // the points after it go along, so only the last of them has to stay inside the clip.
            let old = points.get(i).map_or(0, |n| n.tick);
            let lo = i.checked_sub(1).and_then(|j| points.get(j)).map_or(0, |n| n.tick);
            let hi = if slide { MAX_TICK.saturating_sub(old_end.saturating_sub(old)) } else { points.get(i + 1).map_or(MAX_TICK, |n| n.tick) };
            let to = tick.min(hi).max(lo);
            let moved = if slide { points.get_mut(i..) } else { points.get_mut(i..=i) };
            for pt in moved.into_iter().flatten() {
                pt.tick = pt.tick.saturating_sub(old).saturating_add(to).min(MAX_TICK);
            }
            // It keeps the shape of the stretch after it.
            if let Some(pt) = points.get_mut(i) {
                pt.value = value;
            }
            i
        }
        None => insert_point(points, tick, value),
    };
    Ok(json!({"index": i}))
}

fn automation_remove_point(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "index")?;
    let points = &mut automation_mut(s, p)?.points;
    if i >= points.len() {
        return Err(missing("point", i));
    }
    points.remove(i);
    Ok(Value::Null)
}

fn automation_remove(s: &mut Session, p: &Value) -> Result<Value> {
    let i = need_index(p, "automation")?;
    let project = s.edit();
    if i >= project.automation.len() {
        return Err(missing("automation clip", i));
    }
    project.automation.remove(i);
    for clips in project.clip_lists() {
        clips.retain(|c| c.source != ClipSource::Automation { index: i });
    }
    for clip in project.clip_lists().flatten() {
        if let ClipSource::Automation { index } = &mut clip.source
            && *index > i
        {
            *index -= 1;
        }
    }
    Ok(Value::Null)
}

/// Stars an automation clip for the browser's Favourites, or takes its star off. The star is the
/// clip's own, so it moves with it when an earlier clip is deleted.
fn automation_favorite(s: &mut Session, p: &Value) -> Result<Value> {
    let i = p.get("automation").and_then(whole).ok_or_else(|| Error::BadParam("'automation' (a non-negative integer) is required".into()))?;
    let starred = s.project.automation.get(i).ok_or_else(|| missing("automation clip", i))?.favorite;
    let on = match p.get("on") {
        None => !starred,
        Some(on) => on.as_bool().ok_or_else(|| Error::BadParam("'on' must be true or false".into()))?,
    };
    if let Some(clip) = s.edit().automation.get_mut(i) {
        clip.favorite = on;
    }
    Ok(json!({"automation": i, "on": on}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A project written by a newer LoopCraft that uses an instrument this version does not know
    /// still opens (sanitise's "what this one does not know was left out"), rather than not at all.
    #[test]
    fn a_newer_project_with_an_unknown_instrument_still_opens() {
        let mut s = Session::default();
        s.execute("channel.step", &json!({"channel": 0, "step": 4})).unwrap();
        // A later format, and a later build that added the instrument without a new format number.
        for version in [loopcraft_project::VERSION + 1, loopcraft_project::VERSION] {
            let mut doc = serde_json::to_value(&*s.project).unwrap();
            doc["version"] = json!(version);
            // The instrument of the channel the notes are on.
            doc["channels"][0]["plugin"]["kind"] = json!("future-synth");
            let dir = std::env::temp_dir().join(format!("loopcraft-newer-{}-{version}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("from-a-newer-version.loopproj");
            std::fs::write(&path, serde_json::to_vec_pretty(&doc).unwrap()).unwrap();

            let mut opened = Session::default();
            let out = opened.execute("file.open", &json!({"path": path}));
            std::fs::remove_dir_all(&dir).unwrap();
            let out = out.unwrap_or_else(|e| panic!("format {version}: the whole project is refused: {e}"));
            assert!(out["warnings"].to_string().contains("newer LoopCraft"), "{out}");
            assert!(!opened.project.patterns[0].notes.is_empty(), "{out}");
            assert_eq!(opened.project.patterns[0].notes, s.project.patterns[0].notes, "the notes the user wrote are there");
            assert_eq!(opened.project.channels.len(), s.project.channels.len(), "their channel stays");
            assert!(opened.project.channels[0].muted, "and plays nothing in place of the unknown instrument");
            // Saving does not silently replace the newer file with what is left of it.
            assert_eq!(opened.path, None, "format {version}");
            assert!(opened.execute("file.save", &json!({})).is_err(), "a save asks where to");
        }
    }

    /// The playlist's Lengthen and Shorten keys: one command changes every taken clip's length, a
    /// shortening stops at a cell (or at a clip already shorter than one), and the press is one
    /// undo step however many clips it changed.
    #[test]
    fn a_length_change_of_several_clips_is_one_step() {
        let mut s = Session::default();
        for (start, len) in [(0, 384), (768, 48)] {
            s.execute("playlist.addClip", &json!({"start": start, "len": len})).unwrap();
        }
        let lens = |s: &Session| s.project.clips.iter().map(|c| c.len).collect::<Vec<_>>();
        let before = s.project.clone();

        s.execute("playlist.setClip", &json!({"clips": [0, 1], "dlen": 96})).unwrap();
        let longer = lens(&s);
        assert!(longer[0] > 384 && longer[1] > 48, "{longer:?}");
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before, "one press is one undo step");

        s.execute("playlist.setClip", &json!({"clips": [0, 1], "dlen": -960, "least": 96})).unwrap();
        let shorter = lens(&s);
        assert!(shorter[0] == 96 && shorter[1] == 48, "a shortening stops at a cell, or at a clip already shorter: {shorter:?}");
    }

    #[test]
    fn removing_a_reused_channel_id_follows_all_rows_that_leave_the_rack() {
        use loopcraft_project::envelope_controller as ev;

        let mut s = Session::default();
        s.edit().channels[0].id = u32::MAX;
        s.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        let last = s.project.channels.len() - 1;
        assert_eq!(s.project.channels[last].id, u32::MAX);
        let watched = s.project.channels[1].id;
        s.execute("mixer.addEffect", &json!({"insert": 2, "kind": "envelope-controller"})).unwrap();
        s.execute("mixer.effect", &json!({"insert": 2, "slot": 0, "param": "channel", "value": 2.0})).unwrap();
        let before = s.project.clone();
        s.execute("channel.remove", &json!({"channel": last})).unwrap();
        assert_eq!(s.project.channels.len(), last - 1);
        assert_eq!(s.project.mixer[2].effects[0].plugin.get(ev::CHANNEL), 1.0);
        assert_eq!(s.project.channels[0].id, watched);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_batch_delete_keeps_the_channel_picked_by_the_envelope_controller_lfo() {
        use loopcraft_project::{LfoShape, envelope_controller as ev};

        let mut s = Session::default();
        s.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        let watched = s.project.channels[4].id;
        s.execute("mixer.addEffect", &json!({"insert": 2, "kind": "envelope-controller"})).unwrap();
        let target = json!({"type": "effect-param", "insert": 2, "slot": 0, "param": ev::CHANNEL});
        s.execute("automation.add", &json!({"target": target, "points": [[0, 1.0], [384, 1.0]]})).unwrap();
        let clip = &mut s.edit().automation[0];
        clip.min = 1.0 / ev::MAX_CHANNEL;
        clip.max = 2.75 / ev::MAX_CHANNEL;
        clip.lfo.on = true;
        clip.lfo.shape = LfoShape::Square;
        clip.lfo.depth = 0.56;
        let selected = |s: &Session| {
            let clip = &s.project.automation[0];
            let scale = s.project.automation_scale(&clip.target).unwrap();
            let row = scale.units(clip.value_at(0.0, 120.0).unwrap()).round() as usize;
            s.project.channels[row - 1].id
        };
        let before = s.project.clone();
        for row in [3, 0] {
            s.execute("channel.remove", &json!({"channel": row})).unwrap();
        }
        let expected = selected(&s);
        assert_eq!(expected, watched);
        s.execute("edit.undo", &json!({})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
        s.execute("channel.remove", &json!({"channels": [0, 3]})).unwrap();
        assert_eq!(selected(&s), expected);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
    }

    #[test]
    fn a_shared_channel_id_remaps_the_envelope_controller_lfo_once_per_deletion() {
        use loopcraft_project::{LfoShape, envelope_controller as ev};

        let mut s = Session::default();
        s.edit().channels[1].id = u32::MAX;
        s.execute("channel.add", &json!({"kind": "triple-osc"})).unwrap();
        assert_eq!(s.project.channels[4].id, u32::MAX);
        let watched = s.project.channels[2].id;
        s.execute("mixer.addEffect", &json!({"insert": 2, "kind": "envelope-controller"})).unwrap();
        let target = json!({"type": "effect-param", "insert": 2, "slot": 0, "param": ev::CHANNEL});
        s.execute("automation.add", &json!({"target": target, "points": [[0, 1.0], [384, 1.0]]})).unwrap();
        let clip = &mut s.edit().automation[0];
        clip.min = 1.0 / ev::MAX_CHANNEL;
        clip.max = 2.75 / ev::MAX_CHANNEL;
        clip.lfo.on = true;
        clip.lfo.shape = LfoShape::Square;
        clip.lfo.depth = 0.56;
        let before = s.project.clone();

        s.execute("channel.remove", &json!({"channel": 4})).unwrap();
        assert_eq!(s.project.channels.len(), 3);
        let clip = &s.project.automation[0];
        let scale = s.project.automation_scale(&clip.target).unwrap();
        let row = scale.units(clip.value_at(0.0, 120.0).unwrap()).round() as usize;
        assert_eq!(s.project.channels[row - 1].id, watched);

        s.execute("channel.remove", &json!({"channel": 0})).unwrap();
        let expected = s.project.clone();
        s.execute("edit.undo", &json!({})).unwrap();
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
        s.execute("channel.remove", &json!({"channels": [0, 4]})).unwrap();
        assert_eq!(s.project.automation, expected.automation);
        assert_eq!(s.project.channels, expected.channels);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
    }

    #[test]
    fn deleting_channels_together_keeps_the_focus_and_removes_their_clips_in_one_step() {
        let mut s = Session::default();
        for channel in &mut s.edit().channels {
            channel.plugin = Plugin::new(PluginKind::Sampler);
        }
        for channel in 0..4 {
            s.execute("channel.step", &json!({"channel": channel, "step": 0})).unwrap();
            s.execute("playlist.addClip", &json!({"audio": channel, "start": 0})).unwrap();
        }
        s.execute("channel.select", &json!({"channel": 2})).unwrap();
        let before = s.project.clone();
        let ids = channel_ids(&s);
        assert_eq!(s.execute("channel.remove", &json!({"channels": []})).unwrap(), json!({"channels": 0}));
        assert!(s.execute("channel.remove", &json!({"channels": [0, 9]})).is_err());
        assert_eq!(s.project, before);

        assert_eq!(s.execute("channel.remove", &json!({"channels": [3, 0, 3]})).unwrap(), json!({"channels": 2}));
        assert_eq!((channel_ids(&s), s.channel), (vec![ids[1], ids[2]], 1));
        assert_eq!(s.project.clips, before.clips[1..3]);
        assert_eq!(s.project.patterns[0].notes.len(), 2);
        s.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(s.project, before);
        assert!(s.execute("channel.remove", &json!({"channel": 0})).unwrap().is_null());
    }

    #[test]
    fn channel_step_refuses_a_step_outside_the_rack() {
        let mut s = Session::default();
        s.execute("channel.step", &json!({"channel": 0, "step": 0})).unwrap();
        let before = s.project.clone();
        for step in [json!(-1), json!(2.7), json!(4097), json!(99999)] {
            for p in [json!({"channel": 0, "step": step, "on": true}), json!({"channel": 0, "step": step})] {
                let err = s.execute("channel.step", &p).unwrap_err().to_string();
                assert!(err.contains("whole number from 0 to 4096"), "{p}: {err}");
            }
        }
        assert_eq!(*before, *s.project, "a refused step changes nothing");
        assert_eq!(s.execute("channel.step", &json!({"channel": 0, "step": 4096, "on": true})).unwrap(), json!({"on": true}));
    }
}
