//! The parity catalog: the incumbent workstation's main-menu tree, written down from observing
//! its menus, each entry paired with the LoopCraft command id that implements (or will implement)
//! it. An entry is *live* when that command is registered, so the catalog is both the parity
//! metric (`cargo xtask parity`) and the work list. Vendor-only items (store, account, cloud
//! subscription) are left out: they have no open-source equivalent.

use crate::{COMMANDS, LINKS};

/// (menu path, command id)
pub const CATALOG: &[(&str, &str)] = &[
    ("File/New", "file.new"),
    ("File/New from template", "file.newFromTemplate"),
    ("File/Open", "file.open"),
    ("File/Save", "file.save"),
    ("File/Save as", "file.saveAs"),
    ("File/Save new version", "file.saveNewVersion"),
    ("File/Save as template", "file.saveAsTemplate"),
    ("File/Import/MIDI file", "file.importMidi"),
    ("File/Import/Audio file", "file.importSample"),
    ("File/Export/WAV file", "file.export"),
    ("File/Export/MP3 file", "file.exportMp3"),
    ("File/Export/OGG file", "file.exportOgg"),
    ("File/Export/FLAC file", "file.exportFlac"),
    ("File/Export/MIDI file", "file.exportMidi"),
    ("File/Export/Zipped loop package", "file.exportZip"),
    ("File/Export/Project data files", "file.exportData"),
    ("File/Export/All playlist tracks (stems)", "file.exportStems"),
    ("File/Revert to last backup", "file.revert"),
    ("File/Exit", "file.exit"),
    ("Edit/Undo", "edit.undo"),
    ("Edit/Redo", "edit.redo"),
    ("Edit/Cut", "edit.cut"),
    ("Edit/Copy", "edit.copy"),
    ("Edit/Paste", "edit.paste"),
    ("Add/Instrument channel", "channel.add"),
    ("Add/Effect", "mixer.addEffect"),
    ("Add/Plugin picker", "view.pluginPicker"),
    ("Add/Browse presets", "view.presets"),
    ("Add/Automation for last tweaked parameter", "automation.addForLastTweaked"),
    ("Add/Pattern", "pattern.add"),
    ("Patterns/Find first empty", "pattern.firstEmpty"),
    ("Patterns/Find next empty", "pattern.nextEmpty"),
    ("Patterns/Find next empty (no naming)", "pattern.nextEmptyNoName"),
    ("Patterns/Select in playlist", "pattern.selectInPlaylist"),
    ("Patterns/Rename and color", "pattern.set"),
    ("Patterns/Random color", "pattern.randomColor"),
    ("Patterns/Open in project browser", "pattern.showInBrowser"),
    ("Patterns/Set time signature", "pattern.timeSignature"),
    ("Patterns/Transpose", "pattern.transpose"),
    ("Patterns/Insert one", "pattern.insert"),
    ("Patterns/Clone", "pattern.clone"),
    ("Patterns/Delete", "pattern.remove"),
    ("Patterns/Move up", "pattern.moveUp"),
    ("Patterns/Move down", "pattern.moveDown"),
    ("Patterns/Split by channel", "pattern.splitByChannel"),
    ("Patterns/Quick render as audio clip", "pattern.quickRender"),
    ("Patterns/Render as audio clip", "pattern.render"),
    ("Patterns/Render and replace", "pattern.renderAndReplace"),
    ("View/Playlist", "view.playlist"),
    ("View/Piano roll", "view.pianoRoll"),
    ("View/Channel rack", "view.channelRack"),
    ("View/Mixer", "view.mixer"),
    ("View/Browser", "view.browser"),
    ("View/Project picker", "view.projectPicker"),
    ("View/Plugin picker", "view.pluginPicker"),
    ("View/Tempo tapper", "view.tempoTapper"),
    ("View/Touch controller", "view.touchController"),
    ("View/Script output", "view.scriptOutput"),
    ("View/Toolbars", "view.toolbars"),
    ("View/Plugin performance monitor", "view.performanceMonitor"),
    ("View/Close all windows", "view.closeAll"),
    ("View/Close all plugin windows", "view.closePlugins"),
    ("View/Close all unfocused windows", "view.closeUnfocused"),
    ("View/Align all channel editors", "view.alignEditors"),
    ("View/Arrange windows", "view.arrange"),
    ("View/Background", "view.background"),
    ("View/Undo history", "view.undoHistory"),
    ("View/Generators in use", "view.generatorsInUse"),
    ("View/Effects in use", "view.effectsInUse"),
    ("View/Remote control", "view.remoteControl"),
    ("View/Plugin database", "view.pluginDatabase"),
    ("Options/MIDI settings", "options.midi"),
    ("Options/Audio settings", "options.audio"),
    ("Options/General settings", "options.general"),
    ("Options/File settings", "options.files"),
    ("Options/Theme settings", "options.theme"),
    ("Options/Manage plugins", "options.plugins"),
    ("Options/Project general settings", "options.project"),
    ("Options/Project info", "options.projectInfo"),
    ("Options/Debugging log", "options.log"),
    ("Options/Enable MIDI remote control", "options.midiRemote"),
    ("Options/Enable MIDI output", "options.midiOutput"),
    ("Options/Enable MIDI master sync", "options.midiSync"),
    ("Options/Typing keyboard to piano", "options.typingKeyboard"),
    ("Options/Metronome", "options.metronome"),
    ("Options/Recording precount", "options.precount"),
    ("Options/Start on input", "options.startOnInput"),
    ("Options/Blend recorded notes", "options.blendNotes"),
    ("Options/Step edit", "options.stepEdit"),
    ("Options/Loop record", "options.loopRecord"),
    ("Options/Auto scrolling", "options.autoScroll"),
    ("Options/Enable groups", "options.groups"),
    ("Options/Multilink to controllers", "options.multilink"),
    ("Tools/Browser find", "tools.browserFind"),
    ("Tools/One-click audio recording", "tools.recordAudio"),
    ("Tools/Stem separation", "tools.stems"),
    ("Tools/Riff machine", "tools.riffMachine"),
    ("Tools/Chord progression tool", "tools.chordProgression"),
    ("Tools/Control creator", "tools.controlCreator"),
    ("Tools/Dump score log to selected pattern", "tools.dumpScoreLog"),
    ("Tools/Clear log", "tools.clearScoreLog"),
    ("Tools/Macros/Stop sound", "transport.panic"),
    ("Tools/Macros/Cancel recording", "transport.cancelRecording"),
    ("Tools/Macros/Prepare for performance mode", "tools.performanceMode"),
    ("Tools/Macros/Prepare for MIDI export", "tools.prepareMidiExport"),
    ("Tools/Macros/Select unused channels", "channel.selectUnused"),
    ("Tools/Macros/Purge unused audio clips", "tools.purgeAudioClips"),
    ("Tools/Macros/Switch smart disable for all plugins", "tools.smartDisable"),
    ("Tools/Macros/Lock all playlist tracks to content", "playlist.lockTracks"),
    ("Tools/Macros/Unlock all playlist tracks from content", "playlist.unlockTracks"),
    ("Tools/Macros/Reset empty playlist tracks", "playlist.resetEmptyTracks"),
    ("Tools/Last tweaked", "tools.lastTweaked"),
    ("Help/Help index", "help.index"),
    ("Help/Tutorials", "help.tutorials"),
    ("Help/Diagnostics", "help.diagnostics"),
    ("Help/What's new", "help.whatsNew"),
    ("Help/Homepage", "help.website"),
    ("Help/Community", "help.discord"),
    ("Help/About", "help.about"),
];

/// RFC-0052 hand marks for catalog ids that aren't engine commands: `(id, headless, reach, why)`.
///
/// `headless` is `no` or `partial`; `reach` is `window` (needs a desktop window, dialog or pointer),
/// `os` (needs an OS service the engine doesn't wrap) or `engine-gap` (could be an engine command,
/// isn't one yet). `yes` is never written here: an id is `yes` only when it is in [`COMMANDS`], the
/// registry `loopcraft-cli` and the MCP server load. A [`LINKS`] entry is live for the menu but opens
/// a web page, so it is not `yes`. An unmarked id is `unknown`; [`headless_errors`] rejects stale marks.
pub const HEADLESS: &[(&str, &str, &str, &str)] = &[
    ("tools.stems", "no", "engine-gap", "stem separation could be an engine command"),
    ("help.index", "no", "os", "opens a web page in the browser"),
    ("help.tutorials", "no", "os", "opens a web page in the browser"),
    ("help.whatsNew", "no", "os", "opens a web page in the browser"),
    ("help.website", "no", "os", "opens a web page in the browser"),
    ("help.discord", "no", "os", "opens a web page in the browser"),
];

/// Whether `id` is an engine command (not a link).
pub fn is_command(id: &str) -> bool {
    COMMANDS.iter().any(|c| c.id == id)
}

/// The RFC-0052 `(headless, reach, why)` of a catalog id: `yes` for an engine command, else its
/// mark in `marks`, else `unknown`.
pub fn headless_of<'a>(id: &str, command: bool, marks: &[(&'a str, &'a str, &'a str, &'a str)]) -> (&'a str, Option<&'a str>, &'a str) {
    if command {
        return ("yes", None, "");
    }
    marks.iter().find(|m| m.0 == id).map_or(("unknown", None, ""), |m| (m.1, Some(m.2), m.3))
}

/// Problems with `marks` against `ids` (`(id, is engine command)`): bad values, repeats, ids not
/// in the catalog, and marks on engine commands (they would hide a `yes`).
pub fn headless_errors(marks: &[(&str, &str, &str, &str)], ids: &[(&str, bool)]) -> Vec<String> {
    let mut errs = Vec::new();
    for (i, (id, value, reach, _)) in marks.iter().enumerate() {
        if !matches!(*value, "no" | "partial") {
            errs.push(format!("headless mark `{id}`: `{value}` is not `no` or `partial` (`yes` comes from the registry)"));
        }
        if !matches!(*reach, "window" | "os" | "engine-gap") {
            errs.push(format!("headless mark `{id}`: reach `{reach}` is not window, os or engine-gap"));
        }
        if marks[..i].iter().any(|m| m.0 == *id) {
            errs.push(format!("headless mark `{id}` is written twice"));
        }
        match ids.iter().find(|x| x.0 == *id) {
            None => errs.push(format!("headless mark `{id}` is not a catalog id")),
            Some((_, true)) => errs.push(format!("headless mark `{id}` is stale: it is an engine command, so it is `yes`")),
            Some(_) => {}
        }
    }
    errs
}

pub fn is_live(command: &str) -> bool {
    COMMANDS.iter().any(|c| c.id == command) || LINKS.iter().any(|l| l.0 == command)
}

/// (live entries, total entries)
pub fn parity() -> (usize, usize) {
    (CATALOG.iter().filter(|(_, id)| is_live(id)).count(), CATALOG.len())
}

/// The parity report as Markdown (`docs/parity.md`).
pub fn report() -> String {
    let (live, total) = parity();
    let mut out = format!(
        "# Menu parity\n\nGenerated by `cargo xtask parity`; do not edit.\n\n**{live} of {total} catalogued menu actions are live ({:.0}%).** This measures breadth of the menu tree only: \
         see [ROADMAP.md](../ROADMAP.md) for instruments, effects, editors and file formats.\n\n",
        100.0 * live as f64 / total.max(1) as f64
    );
    let mut rows = String::new();
    let mut values: Vec<(&str, Option<&str>)> = Vec::new();
    for (path, id) in CATALOG {
        let (value, reach, why) = headless_of(id, is_command(id), HEADLESS);
        values.push((value, reach));
        let cell = reach.map_or_else(|| value.to_string(), |r| format!("{value}, reach: {r} ({why})"));
        rows += &format!("| {} | {} | `{id}` | {cell} |\n", if is_live(id) { "✅" } else { "·" }, path.replace('/', " ▸ "));
    }
    let count = |v: &str| values.iter().filter(|h| h.0 == v).count();
    let no = |r: &str| values.iter().filter(|h| h.0 == "no" && h.1 == Some(r)).count();
    out += &format!(
        "**Headless ([RFC-0052](https://github.com/storytold/craft-contrib/blob/main/rfcs/0052-headless-reach.md)): {} yes, {} no (window {}, os {}, engine-gap {}), {} partial, {} unknown.** \
         An action is `headless: yes` when its id is an engine command, so `loopcraft-cli` and the MCP server reach it; a help link \
         is live in the menu but opens the browser. Other values are the hand marks in `HEADLESS` (`crates/engine/src/catalog.rs`).\n\n",
        count("yes"),
        count("no"),
        no("window"),
        no("os"),
        no("engine-gap"),
        count("partial"),
        count("unknown")
    );
    out += "| | Menu action | Command | Headless |\n|:-:|---|---|---|\n";
    out + &rows
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The floor only ever rises: raise it whenever commands land.
    const FLOOR: usize = 117;

    #[test]
    fn parity_never_drops() {
        let (live, total) = parity();
        assert!(live >= FLOOR, "menu parity fell to {live}/{total}; a catalogued command was removed or renamed");
        assert!(report().contains("| ✅ | File ▸ New | `file.new` | yes |"));
    }

    #[test]
    fn headless_marks_are_current() {
        let ids: Vec<(&str, bool)> = CATALOG.iter().map(|(_, id)| (*id, is_command(id))).collect();
        let errs = headless_errors(HEADLESS, &ids);
        assert!(errs.is_empty(), "{errs:?}");
    }

    #[test]
    fn a_link_is_live_but_not_headless() {
        let r = report();
        assert!(is_live("help.website") && !is_command("help.website"));
        assert!(r.contains("| `help.website` | no, reach: os"), "{r}");
        let yes = CATALOG.iter().filter(|(_, id)| is_command(id)).count();
        assert!(r.contains(&format!("{yes} yes,")), "{r}");
        assert!(yes < parity().0, "links count as live, not as headless");
    }

    #[test]
    fn bad_headless_marks_are_refused() {
        let ids = [("a.b", true), ("c.d", false)];
        let marks = [("c.d", "yes", "os", ""), ("c.d", "no", "desk", ""), ("a.b", "no", "os", ""), ("z.z", "no", "os", "")];
        let errs = headless_errors(&marks, &ids);
        for want in ["is not `no` or `partial`", "reach `desk`", "written twice", "`a.b` is stale", "`z.z` is not a catalog id"] {
            assert!(errs.iter().any(|e| e.contains(want)), "{want}: {errs:?}");
        }
        assert_eq!(headless_of("a.b", true, &marks).0, "yes");
        assert_eq!(headless_of("q.q", false, &marks).0, "unknown");
    }
}
