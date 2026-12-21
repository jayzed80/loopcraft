//! The browser: tabs and a search field over a tree of the current project, the plugin database
//! and the user's folders. Rows are bare lettering with a small icon; the row under the pointer
//! lights up. Clicking a folder opens or closes it, an instrument adds a channel, an effect goes
//! onto the selected mixer track, an audio or MIDI file is auditioned (and loaded on a double-click).
//! With the pointer over the browser the arrow keys walk the rows and Enter loads. Audio files,
//! SoundFonts, plugins, patterns and automation clips can be dragged out, onto the channel rack, the
//! playlist, the piano roll or a mixer track: [`DragPayload`]'s methods here say what a drop does where.
//!
//! Its title bar has the options menu, Collapse all and Back (to the row selected before). Any
//! file, instrument, effect or preset can be starred (from its menu, or the star at its right
//! end under the pointer) to keep it in the Favourites tab, and tagged from its menu; the TAGS
//! key in the footer narrows the tree to what carries the tags chosen. A file selected shows its
//! title, date, size and path over the footer.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::Arc;

use egui::{Color32, Key, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use loopcraft_engine::{library, presets, userpresets};
use loopcraft_project::{PluginKind, Project};
use serde_json::{Value, json};

use crate::theme::{self as t, font, line};
use crate::{DragPayload, LoopcraftApp, widgets};

/// The tabs: the name in their ids, what assistive technology calls them, their glyphs and hints.
const TABS: [(&str, &str, widgets::Icon, &str); 5] = [
    ("all", "All", widgets::Icon::Wave, "All: the project, the plugins and your folders"),
    ("project", "Project", widgets::Icon::File, "Current project: its patterns, automation clips, history and channels"),
    ("plugins", "Plugins", widgets::Icon::Speaker, "Plugin database: the instruments and effects, and their presets"),
    ("files", "Files", widgets::Icon::Folder, "Files: the folders you have added"),
    ("favorites", "Favourites", widgets::Icon::Star, "Favourites: every file, instrument, effect, preset and automation clip you starred"),
];
/// The Favourites tab.
const FAVOURITES: usize = 4;
/// Every section of the tree, by its key in `browser_closed`: Collapse all closes them all.
const SECTIONS: [&str; 11] = ["project", "patterns", "automation", "history", "channels", "plugins", "generators", "effects", "presets", "files", "favorites"];
/// The heights of the title bar, the footer and the panel about the selected file.
const HEADER: f32 = 22.0;
const FOOTER: f32 = 27.0;
const ABOUT: f32 = 84.0;
/// The menu items that star a row and take its star off.
const STAR: &str = "Add to favourites";
const UNSTAR: &str = "Remove from favourites";
/// The most rows Back remembers.
const MAX_BACK: usize = 64;
/// The folders below an added one the file tree goes into, as deep as a search looks.
const MAX_DEPTH: usize = 8;
/// File matches one search shows; past that it asks for a narrower one.
const MAX_FOUND: usize = 300;
const ROW: f32 = 23.0;
const INDENT: f32 = 13.0;
/// Room left of the tree's first level.
const GUTTER: f32 = 13.0;
pub(crate) const REVEAL: &str = "Show in file manager";
/// A file's menu item, away from the folder tree, that opens its folder in the tree with it selected.
const BROWSE: &str = "Open containing folder";
/// A folder's menu item that opens the batch dialog of the audio editor on it.
const PROCESS: &str = "Process…";

#[derive(Clone, Copy, PartialEq)]
enum Glyph {
    Folder { open: bool },
    Pattern,
    Automation,
    Channel,
    Generator,
    Effect,
    Audio,
    Add,
    History,
    None,
}

/// A small original pictogram at `c`, about 12 px across.
fn glyph(p: &egui::Painter, kind: Glyph, c: Pos2, color: Color32) {
    let stroke = Stroke::new(1.3, color);
    match kind {
        Glyph::Folder { open } => {
            let body = Rect::from_center_size(c + vec2(0.0, 1.0), vec2(12.0, 8.0));
            p.rect_filled(Rect::from_min_size(body.left_top() - vec2(0.0, 2.5), vec2(5.5, 3.5)), 1.0, color);
            // (Line art: an open folder shows its flap.)
            p.rect_stroke(body, 1.5, stroke, egui::StrokeKind::Inside);
            if open {
                p.line_segment([body.left_top() + vec2(2.0, 3.0), body.right_top() + vec2(-2.0, 3.0)], stroke);
            }
        }
        Glyph::Pattern => {
            for (i, w) in [8.0, 5.0, 10.0].into_iter().enumerate() {
                p.rect_filled(Rect::from_min_size(c + vec2(-5.0 + i as f32 * 1.5, -4.5 + i as f32 * 3.5), vec2(w, 2.0)), 0.5, color);
            }
        }
        // A curve rising between two points.
        Glyph::Automation => {
            let (from, to) = (c + vec2(-5.0, 3.5), c + vec2(5.0, -3.5));
            let curve: Vec<Pos2> = (0..=8).map(|i| i as f32 / 8.0).map(|f| pos2(from.x + (to.x - from.x) * f, from.y + (to.y - from.y) * f * f)).collect();
            p.add(egui::Shape::line(curve, stroke));
            p.circle_filled(from, 1.6, color);
            p.circle_filled(to, 1.6, color);
        }
        Glyph::Channel => {
            p.circle_stroke(c, 4.5, stroke);
            p.circle_filled(c, 1.8, color);
        }
        Glyph::Generator => {
            p.rect_stroke(Rect::from_center_size(c, vec2(10.0, 9.0)), 1.5, stroke, egui::StrokeKind::Inside);
            for x in [-2.5, 0.0, 2.5] {
                p.line_segment([c + vec2(x, -1.5), c + vec2(x, 2.0)], Stroke::new(1.0, color));
            }
        }
        Glyph::Audio => {
            for (i, h) in [3.0, 8.0, 5.0, 10.0, 4.0].into_iter().enumerate() {
                let x = c.x - 5.0 + i as f32 * 2.5;
                p.line_segment([pos2(x, c.y - h / 2.0), pos2(x, c.y + h / 2.0)], Stroke::new(1.4, color));
            }
        }
        Glyph::History => {
            p.circle_stroke(c, 4.5, stroke);
            p.line_segment([c, c + vec2(0.0, -3.0)], Stroke::new(1.0, color));
            p.line_segment([c, c + vec2(2.5, 0.0)], Stroke::new(1.0, color));
        }
        Glyph::Add => {
            p.line_segment([c - vec2(4.5, 0.0), c + vec2(4.5, 0.0)], stroke);
            p.line_segment([c - vec2(0.0, 4.5), c + vec2(0.0, 4.5)], stroke);
        }
        Glyph::None => {}
        Glyph::Effect => {
            let points: Vec<Pos2> =
                [(-6.0, 0.0), (-3.5, -4.0), (-1.0, 4.0), (1.5, -4.0), (4.0, 4.0), (6.0, 0.0)].into_iter().map(|(x, y)| c + vec2(x, y)).collect();
            p.add(egui::Shape::line(points, stroke));
        }
    }
}

/// A folder entry: name, path and kind ("folder", "audio", "midi", "soundfont" or "project").
type Entry = (String, String, String);

/// The entries in a `browser.list` or `browser.search` reply that are on disk.
fn entries(list: &Value) -> Vec<Entry> {
    let field = |e: &Value, key: &str| Some(e[key].as_str()?.to_string());
    list.as_array().into_iter().flatten().filter_map(|e| Some((field(e, "name")?, field(e, "path")?, field(e, "kind")?))).collect()
}

/// The folders on disk that are open, by path, with what was listed in each. `changed` counts the
/// times one was read, read again or closed: what was made from the listings is good until then.
#[derive(Default)]
pub(crate) struct Listing {
    dirs: HashMap<String, Vec<Entry>>,
    changed: u64,
}

impl Listing {
    fn edit(&mut self) -> &mut HashMap<String, Vec<Entry>> {
        self.changed += 1;
        &mut self.dirs
    }
}

/// A project by identity: the very same one, not one that reads the same.
#[derive(Clone)]
struct Same(Arc<Project>);

impl PartialEq for Same {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Everything the tree is built from while nothing is searched for. For as long as it stays as it
/// is, so does the tree, and the tree is not built again.
#[derive(Clone, PartialEq)]
struct Basis {
    project: Same,
    /// The selected pattern, channel and mixer track, and the automation clip in the editor.
    selected: [usize; 3],
    editing: Option<usize>,
    history: (Vec<&'static str>, Vec<&'static str>),
    /// The revision of the preferences: the plugins on offer, and the favourites among them.
    prefs: u64,
    favorites: Vec<String>,
    items: Vec<String>,
    tags: BTreeMap<String, Vec<String>>,
    filter: Vec<String>,
    folders: Vec<String>,
    /// The user's presets, by the count of changes to them.
    presets: u64,
    listed: u64,
    tab: usize,
    closed: Vec<&'static str>,
    theme: loopcraft_engine::Theme,
}

/// The files one search found. The walk through the folders is made once, when the query or the
/// folders change, never per frame.
#[derive(Clone, Default)]
struct Found {
    query: String,
    roots: Vec<String>,
    files: Vec<Entry>,
    truncated: bool,
}

/// What the browser keeps between frames, in egui's memory under [`State::id`].
#[derive(Clone, Default)]
struct State {
    query: String,
    /// The automation id of the row the keyboard is on.
    selected: String,
    found: Option<Found>,
    /// The file last auditioned and what its decode said about it, for the hint bar.
    info: Option<(String, String)>,
    /// The tree as last built, and what it was built from.
    tree: Option<(Basis, Arc<Vec<Node>>)>,
    /// The rows selected before this one, the last last (Back).
    back: Vec<String>,
    /// The tags the tree is narrowed to: it shows what carries any of them.
    filter: Vec<String>,
    /// The file the panel over the footer is about: its path, then its date and size.
    about: Option<(String, String, String)>,
    /// Whether the selected row is to be brought into view on the next frame.
    reveal: bool,
}

impl State {
    fn id() -> egui::Id {
        egui::Id::unique("browser.state")
    }
}

/// What a row is, which decides what clicks, keys and its right-click menu do.
enum Kind {
    /// A section of the tree, by its key in `browser_closed`.
    Folder(&'static str),
    /// A folder on disk; the ones the user added (`root`) can be removed.
    Dir {
        path: String,
        root: bool,
    },
    /// A file on disk: its path and kind.
    File(String, String),
    /// Runs a command; `menu` is what its right-click menu calls that (no menu when empty).
    Run {
        command: &'static str,
        params: Value,
        menu: &'static str,
    },
    AddFolder,
    /// Lettering only.
    Note,
}

struct Node {
    id: String,
    depth: usize,
    glyph: Glyph,
    text: String,
    tint: Color32,
    /// The selected pattern or channel, or where the project stands in its history.
    current: bool,
    kind: Kind,
}

/// What was done to a row.
#[derive(Clone, Copy)]
enum Act {
    /// The keyboard selection moved onto it.
    Arrive,
    Click,
    /// A double-click or Enter.
    Open,
    Expand,
    Collapse,
    /// An item of its right-click menu, by label.
    Menu(&'static str),
}

/// Where a row's star is kept.
#[derive(Clone, Copy)]
enum Star<'a> {
    /// In the user's favourites, as `browser.favorite` names it: a file by its `path`, an
    /// instrument, an effect or a preset as an `item`.
    Library(&'static str, &'a str),
    /// In the project, on the automation clip of this index: the star goes where the clip goes.
    Clip(usize),
}

impl Star<'_> {
    /// The command that stars the row, or takes its star off.
    fn toggle(self) -> (&'static str, Value) {
        match self {
            Star::Library(param, key) => ("browser.favorite", json!({param: key})),
            Star::Clip(automation) => ("automation.favorite", json!({"automation": automation})),
        }
    }

    /// Whether the row is starred: `favorites` are the files starred, `items` the rest.
    fn on(self, project: &Project, favorites: &[String], items: &[String]) -> bool {
        match self {
            Star::Library("path", path) => favorites.iter().any(|f| f == path),
            Star::Library(_, item) => items.iter().any(|f| f == item),
            Star::Clip(i) => project.automation.get(i).is_some_and(|clip| clip.favorite),
        }
    }
}

impl Node {
    /// What the user's tags are kept by: a file's path, any other row's id.
    fn key(&self) -> &str {
        if let Kind::File(path, _) = &self.kind { path } else { &self.id }
    }

    /// How the row is starred, for a row that can be.
    fn star(&self) -> Option<Star<'_>> {
        match &self.kind {
            Kind::File(path, _) => Some(Star::Library("path", path)),
            Kind::Run { command: "channel.add" | "mixer.addEffect" | "preset.apply", .. } => Some(Star::Library("item", &self.id)),
            Kind::Run { command: "automation.edit", params, .. } => params["automation"].as_u64().map(|i| Star::Clip(i as usize)),
            _ => None,
        }
    }

    /// Whether the row is a thing the user can tag: a file, a pattern, an automation clip, a channel, a plugin or a preset (no step of the history).
    fn taggable(&self) -> bool {
        matches!(&self.kind, Kind::File(..)) || matches!(&self.kind, Kind::Run { command, .. } if *command != "edit.step")
    }

    /// What the hint bar says of the row. (A file says where it is instead, or what it holds.)
    fn hint(&self) -> &str {
        match &self.kind {
            Kind::Folder(_) => "Click to open or close this section",
            Kind::Dir { root: true, .. } => "One of your folders: click to open or close it, right-click to rescan it, process its audio files or remove it",
            Kind::Dir { .. } => "Folder: click to open or close it, right-click to rescan it or process its audio files",
            Kind::File(path, _) => path,
            Kind::Run { command, .. } => match *command {
                "pattern.select" => "Pattern: click to select it, or drag it onto the playlist",
                "automation.edit" => "Automation clip: click to edit its curve, or drag it onto the playlist",
                "channel.select" => "Channel: click to select it",
                "edit.step" => "History: click to go back or forward to this step",
                "channel.add" => "Instrument: click to add it as a channel, or drag it onto the channel rack",
                "mixer.addEffect" => "Effect: click to add it to the selected mixer track, or drag it onto a track",
                _ => "Preset: click to load it into the selected channel or mixer track; right-click for the same",
            },
            Kind::AddFolder => "Add a folder of yours: its audio, MIDI and project files are listed and searched here",
            // Lettering only: it says what it says.
            Kind::Note => &self.text,
        }
    }

    /// What dragging the row out of the browser carries: an audio file, a SoundFont or a MIDI
    /// file, a plugin, a pattern or an automation clip. The other rows stay where they are.
    fn payload(&self) -> Option<DragPayload> {
        match &self.kind {
            Kind::File(path, kind) if matches!(kind.as_str(), "audio" | "soundfont" | "midi") => Some(DragPayload::File(path.clone(), kind.clone())),
            Kind::Run { command: "channel.add" | "mixer.addEffect", params, .. } => {
                params["kind"].as_str().and_then(PluginKind::from_id).map(DragPayload::Plugin)
            }
            Kind::Run { command: "pattern.select", params, .. } => params["pattern"].as_u64().map(|i| DragPayload::Pattern(i as usize)),
            Kind::Run { command: "automation.edit", params, .. } => params["automation"].as_u64().map(|i| DragPayload::Automation(i as usize)),
            _ => None,
        }
    }
}

/// The `channel.add` parameters of a channel that plays the file at `path`: a sampler for audio,
/// the SoundFont player for a SoundFont, named after the file.
fn channel_for(path: &str, kind: &str) -> Value {
    let plugin = if kind == "soundfont" { PluginKind::SoundFont } else { PluginKind::Sampler };
    json!({"kind": plugin.id(), "sample": path, "name": Path::new(path).file_stem().and_then(|stem| stem.to_str())})
}

impl LoopcraftApp {
    /// Takes the file at `path` into the project by its kind (`library::kind_of`), opened in the
    /// browser or dropped on the window: a project opens, a MIDI file opens its import dialog, a
    /// SoundFont gets a player channel and audio a sampler.
    pub(crate) fn open_file(&mut self, path: &str, kind: &str) {
        let (command, params) = match kind {
            // Opening replaces the project: unsaved work is asked about first, as File ▸ Open does.
            "project" => return self.invoke_with("file.open", json!({"path": path})),
            "midi" => return self.invoke_with("file.importMidi", json!({"path": path})),
            "soundfont" => ("channel.add", channel_for(path, kind)),
            _ => ("file.importSample", json!({"path": path})),
        };
        self.exec(command, params);
    }
}

/// What letting go of a drag does, by where: the command and its parameters, or nothing.
impl DragPayload {
    /// The import of a MIDI file dropped where it adds channels (the rack, the playlist): the
    /// project keeps its tempo. Nothing for anything else.
    fn midi(&self, place: Value) -> Option<(&'static str, Value)> {
        let DragPayload::File(path, kind) = self else { return None };
        let mut params = place;
        (params["path"], params["mode"], params["tempo"]) = (json!(path), json!("appendChannels"), json!(false));
        (kind == "midi").then_some(("file.importMidi", params))
    }

    /// On the piano roll showing `pattern` for `channel`, its start at `tick`: a MIDI file's notes
    /// go in (a file of several tracks opens the import dialog set to that, to choose one or all),
    /// and so do the notes a pattern holds for the channel. A pattern with none is nothing to it.
    pub(crate) fn on_piano(&self, project: &Project, channel: usize, pattern: usize, tick: u32) -> Option<(&'static str, Value)> {
        match self {
            // The channel goes by its id too, so that the dialog keeps to it while the rack changes.
            DragPayload::File(path, kind) if kind == "midi" => {
                let id = project.channels.get(channel)?.id;
                let params =
                    json!({"path": path, "mode": "intoPattern", "channel": channel, "channel_id": id, "pattern": pattern, "tick": tick, "choose": true});
                Some(("view.midiImport", params))
            }
            DragPayload::Pattern(from) => {
                let id = project.channels.get(channel)?.id;
                let holds = project.patterns.get(*from)?.notes.get(&id).is_some_and(|notes| !notes.is_empty());
                holds.then(|| ("note.pastePattern", json!({"from": from, "channel": channel, "pattern": pattern, "start": tick})))
            }
            _ => None,
        }
    }

    /// Whether this is a file a channel playing a `kind` instrument can load in place of its own.
    pub(crate) fn loads_into(&self, kind: PluginKind) -> bool {
        matches!(self, DragPayload::File(_, file) if kind.plays_files() && file != "midi" && (file == "soundfont") == (kind == PluginKind::SoundFont))
    }

    /// On the channel rack: a file goes into the channel `over` (one that [`Self::loads_into`]
    /// it: a kit takes it on its first free pad), else it or an instrument becomes a new channel in
    /// row `at`. A MIDI file becomes a channel for each of its tracks, with their pattern and clip.
    pub(crate) fn on_rack(&self, over: Option<usize>, at: usize) -> Option<(&'static str, Value)> {
        if let Some(import) = self.midi(json!({})) {
            return Some(import);
        }
        let mut added = match (self, over) {
            (DragPayload::File(path, _), Some(channel)) => return Some(("channel.sample", json!({"channel": channel, "path": path}))),
            (DragPayload::File(path, kind), None) => channel_for(path, kind),
            (DragPayload::Plugin(kind), _) if kind.is_generator() => json!({"kind": kind.id()}),
            _ => return None,
        };
        added["at"] = json!(at);
        Some(("channel.add", added))
    }

    /// On pad `pad` of the Drum Pads kit on `channel`: a file the kit can play becomes the pad's.
    pub(crate) fn on_pad(&self, channel: usize, pad: usize) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::File(path, _) if self.loads_into(PluginKind::DrumPads) => Some(("pads.load", json!({"channel": channel, "pad": pad, "path": path}))),
            _ => None,
        }
    }

    /// On the playlist grid: an audio file becomes a channel and its clip, a pattern or an
    /// automation clip a clip of it, a MIDI file channels and the clips of its patterns from there on.
    pub(crate) fn on_playlist(&self, track: usize, tick: u32) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::File(_, kind) if kind == "midi" => self.midi(json!({"tick": tick, "track": track})),
            DragPayload::File(path, kind) if kind == "audio" => Some(("record.import", json!({"path": path, "tick": tick, "track": track}))),
            DragPayload::Pattern(pattern) => Some(("playlist.addClip", json!({"pattern": pattern, "track": track, "start": tick}))),
            DragPayload::Automation(automation) => Some(("playlist.addClip", json!({"automation": automation, "track": track, "start": tick}))),
            _ => None,
        }
    }

    /// On the editor of a `kind` effect in `slot` of mixer track `insert`: an audio file becomes
    /// the file it plays (a convolution reverb's impulse response).
    pub(crate) fn on_effect(&self, kind: PluginKind, insert: usize, slot: usize) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::File(path, file) if kind.takes_file() && file == "audio" => {
                Some(("mixer.effect", json!({"insert": insert, "slot": slot, "sample": path})))
            }
            _ => None,
        }
    }

    /// On a mixer track: an effect joins its chain.
    pub(crate) fn on_mixer(&self, insert: usize) -> Option<(&'static str, Value)> {
        match self {
            DragPayload::Plugin(kind) if !kind.is_generator() => Some(("mixer.addEffect", json!({"insert": insert, "kind": kind.id()}))),
            _ => None,
        }
    }
}

/// The rows of the tree, top to bottom, as this frame shows them.
struct Tree {
    nodes: Vec<Node>,
    /// What is searched for, trimmed and in lower case; empty shows everything.
    query: String,
    closed: Vec<&'static str>,
    /// The user's tags by [`Node::key`], and the ones the tree is narrowed to (none: no narrowing).
    tags: BTreeMap<String, Vec<String>>,
    filter: Vec<String>,
}

impl Tree {
    /// Whether a search or tags narrow the tree: then every section is open, and the empty ones go.
    fn narrowed(&self) -> bool {
        !self.query.is_empty() || !self.filter.is_empty()
    }

    /// Adds a row, unless a search is on and its lettering does not match, or tags are chosen and it carries none of them.
    fn leaf(&mut self, id: String, depth: usize, glyph: Glyph, text: &str, tint: Color32, current: bool, kind: Kind) {
        let node = Node { id, depth, glyph, text: text.to_string(), tint, current, kind };
        let tagged = self.filter.is_empty() || self.tags.get(node.key()).is_some_and(|tags| tags.iter().any(|tag| self.filter.contains(tag)));
        if tagged && (self.query.is_empty() || text.to_lowercase().contains(&self.query)) {
            self.nodes.push(node);
        }
    }

    /// Adds a row that is there whatever is searched for.
    fn fixed(&mut self, id: String, depth: usize, glyph: Glyph, text: &str, tint: Color32, kind: Kind) {
        self.nodes.push(Node { id, depth, glyph, text: text.to_string(), tint, current: false, kind });
    }

    /// Adds a section and says whether it is open; a search opens them all.
    fn folder(&mut self, key: &'static str, depth: usize, title: &str, tint: Color32) -> bool {
        let open = self.narrowed() || !self.closed.contains(&key);
        self.fixed(format!("browser.folder.{key}"), depth, Glyph::Folder { open }, title, tint, Kind::Folder(key));
        open
    }

    /// Adds a file; `list` tells the places one file can show up in apart (the folder tree, the
    /// favourites, the search results).
    fn file(&mut self, list: &str, depth: usize, name: &str, path: &str, kind: &str) {
        let (glyph, tint) = match kind {
            "audio" => (Glyph::Audio, t::TREE_FILES()),
            "midi" => (Glyph::Pattern, t::TREE_PATTERNS()),
            // An instrument on disk: the instruments' glyph in the files' colour.
            "soundfont" => (Glyph::Generator, t::TREE_FILES()),
            _ => (Glyph::Generator, t::TREE_PROJECT()),
        };
        self.leaf(format!("browser.{list}.{path}"), depth, glyph, name, tint, false, Kind::File(path.to_string(), kind.to_string()));
    }

    /// Adds a folder on disk and, when it is open, what was listed in it.
    fn directory(&mut self, listing: &std::collections::HashMap<String, Vec<Entry>>, path: &str, name: &str, depth: usize, root: bool) {
        let listed = listing.get(path);
        self.fixed(
            format!("browser.dir.{path}"),
            depth,
            Glyph::Folder { open: listed.is_some() },
            name,
            t::TREE_FILES(),
            Kind::Dir { path: path.to_string(), root },
        );
        for (name, full, kind) in listed.into_iter().flatten() {
            if kind != "folder" {
                self.file("file", depth + 1, name, full, kind);
            // An added folder is at depth 1, so the folders below it go down to depth `MAX_DEPTH + 1`.
            } else if depth <= MAX_DEPTH {
                self.directory(listing, full, name, depth + 1, false);
            }
        }
    }

    /// Drops the sections a search left empty: the ones with no deeper row kept after them.
    fn prune(&mut self) {
        let mut below = 0;
        let mut keep: Vec<bool> = (self.nodes.iter().rev())
            .map(|node| {
                let kept = !matches!(node.kind, Kind::Folder(_)) || below > node.depth;
                if kept {
                    below = node.depth;
                }
                kept
            })
            .collect();
        self.nodes.retain(|_| keep.pop().unwrap_or(true));
    }
}

/// The Favourites tab: the files starred, then the instruments, effects, presets and automation clips, in the
/// order they were starred, each as the other tabs show it.
fn starred(app: &mut LoopcraftApp, st: &mut State, favorites: &[String], roots: Vec<String>) -> Vec<Node> {
    let mut tree = Tree { nodes: Vec::new(), query: st.query.trim().to_lowercase(), closed: Vec::new(), tags: library::tags(), filter: st.filter.clone() };
    for path in favorites {
        tree.file("favorite", 0, file_name(path), path, library::kind_of(Path::new(path)));
    }
    // Everything there is, every section open, as the place to find the rest in.
    let mut everything = build(app, st, &[], roots, 0, Vec::new());
    for item in library::favorite_items() {
        if let Some(at) = everything.iter().position(|node| node.id == item && matches!(node.star(), Some(Star::Library(..)))) {
            tree.nodes.push(Node { depth: 0, ..everything.swap_remove(at) });
        }
    }
    // Then the project's own: the automation clips starred in it.
    let project = Arc::clone(&app.session.project);
    for node in everything {
        let clip = if let Some(Star::Clip(i)) = node.star() { project.automation.get(i) } else { None };
        if clip.is_some_and(|clip| clip.favorite) {
            tree.nodes.push(Node { depth: 0, ..node });
        }
    }
    if tree.nodes.is_empty() {
        let note = if tree.narrowed() { "Nothing matches" } else { "Star a file, an instrument, an effect, a preset or an automation clip to keep it here" };
        tree.fixed("browser.favorites.none".into(), 0, Glyph::None, note, t::TEXT_DIM(), Kind::Note);
    }
    tree.nodes
}

/// The files a search for `query` (trimmed, in lower case) finds in the folders `roots`.
fn find(app: &mut LoopcraftApp, query: &str, roots: Vec<String>) -> Found {
    let reply = app.exec("browser.search", json!({"query": query, "limit": MAX_FOUND})).unwrap_or_default();
    let (files, truncated) = (entries(&reply["matches"]), reply["truncated"] == true);
    Found { query: query.to_string(), roots, files, truncated }
}

fn file_name(path: &str) -> &str {
    Path::new(path).file_name().and_then(|n| n.to_str()).unwrap_or(path)
}

/// The tree for the open tab: built when what it shows changes, not every frame. A search asks
/// the engine as it goes, so its tree is built each time.
fn tree(app: &mut LoopcraftApp, st: &mut State, favorites: &[String]) -> Arc<Vec<Node>> {
    let roots = library::folders();
    let (tab, closed) = (app.browser_tab, app.browser_closed.clone());
    if !st.query.trim().is_empty() {
        return Arc::new(build(app, st, favorites, roots, tab, closed));
    }
    let session = &app.session;
    let basis = Basis {
        project: Same(Arc::clone(&session.project)),
        selected: [session.pattern, session.channel, session.insert],
        editing: session.view.automation.clip,
        history: session.history(),
        prefs: loopcraft_engine::prefs::revision(),
        favorites: favorites.to_vec(),
        items: library::favorite_items(),
        tags: library::tags(),
        filter: st.filter.clone(),
        folders: roots.clone(),
        presets: userpresets::revision(),
        listed: app.browser_listing.changed,
        tab: app.browser_tab,
        closed: app.browser_closed.clone(),
        theme: t::current(),
    };
    if let Some((_, nodes)) = st.tree.as_ref().filter(|(of, _)| *of == basis) {
        return Arc::clone(nodes);
    }
    let nodes = Arc::new(build(app, st, favorites, roots, tab, closed));
    st.tree = Some((basis, Arc::clone(&nodes)));
    nodes
}

/// Builds the tree for the tab `tab` with the sections `closed` closed; with a search on or tags
/// chosen, only what matches.
fn build(app: &mut LoopcraftApp, st: &mut State, favorites: &[String], roots: Vec<String>, tab: usize, closed: Vec<&'static str>) -> Vec<Node> {
    if tab == FAVOURITES {
        return starred(app, st, favorites, roots);
    }
    let project = app.session.project.clone();
    let mut tree = Tree { nodes: Vec::new(), query: st.query.trim().to_lowercase(), closed, tags: library::tags(), filter: st.filter.clone() };
    let searching = !tree.query.is_empty();
    let filtering = !tree.filter.is_empty();
    let run = |command, params| Kind::Run { command, params, menu: "" };
    if (tab == 0 || tab == 1) && tree.folder("project", 0, "Current project", t::TREE_PROJECT()) {
        if tree.folder("patterns", 1, "Patterns", t::TREE_PATTERNS()) {
            for (i, pat) in project.patterns.iter().enumerate() {
                tree.leaf(
                    format!("browser.pattern{i}"),
                    2,
                    Glyph::Pattern,
                    &pat.name,
                    t::TREE_PATTERNS(),
                    app.session.pattern == i,
                    run("pattern.select", json!({"pattern": i})),
                );
            }
        }
        // The automation clips: a click opens one in its editor, a drag places it on the playlist.
        if !project.automation.is_empty() && tree.folder("automation", 1, "Automation clips", t::TREE_AUTOMATION()) {
            for (i, clip) in project.automation.iter().enumerate() {
                tree.leaf(
                    format!("browser.automation{i}"),
                    2,
                    Glyph::Automation,
                    &clip.name,
                    t::TREE_AUTOMATION(),
                    app.session.view.automation.clip == Some(i),
                    run("automation.edit", json!({"automation": i})),
                );
            }
        }
        // Undo history: every step by name. Click one to return to just after it. A search is
        // for things, not for what was done to them.
        if !tree.narrowed() && tree.folder("history", 1, "History", t::TREE_HISTORY()) {
            let (undo, redo) = app.session.history();
            let done = undo.len();
            let step = |steps: i64| if steps == 0 { Kind::Note } else { run("edit.step", json!({"steps": steps})) };
            tree.leaf("browser.history.start".into(), 2, Glyph::History, "Project as opened", t::TREE_HISTORY(), done == 0, step(-(done as i64)));
            for (i, label) in undo.iter().enumerate() {
                tree.leaf(format!("browser.history.{i}"), 2, Glyph::History, label, t::TREE_HISTORY(), i + 1 == done, step(-((done - 1 - i) as i64)));
            }
            for (j, label) in redo.iter().enumerate() {
                tree.leaf(format!("browser.history.redo{j}"), 2, Glyph::History, label, t::TEXT_DIM().gamma_multiply(0.6), false, step(j as i64 + 1));
            }
        }
        if tree.folder("channels", 1, "Channels", t::TREE_CHANNELS()) {
            for (i, ch) in project.channels.iter().enumerate() {
                tree.leaf(
                    format!("browser.channel{i}"),
                    2,
                    Glyph::Channel,
                    &ch.name,
                    t::TREE_CHANNELS(),
                    app.session.channel == i,
                    run("channel.select", json!({"channel": i})),
                );
            }
        }
    }
    if (tab == 0 || tab == 2) && tree.folder("plugins", 0, "Plugin database", t::TREE_PLUGINS()) {
        let look = |generator| if generator { (Glyph::Generator, t::TREE_PLUGINS()) } else { (Glyph::Effect, t::TREE_EFFECTS()) };
        for (key, title, generators, command, menu) in [
            ("generators", "Generators", true, "channel.add", "Add as channel"),
            ("effects", "Effects", false, "mixer.addEffect", "Add to selected mixer track"),
        ] {
            let (icon, tint) = look(generators);
            if tree.folder(key, 1, title, tint) {
                for kind in loopcraft_engine::workspace::visible_kinds().into_iter().filter(|k| k.is_generator() == generators) {
                    let params = json!({"kind": kind.id()});
                    let name = crate::workspace::kind_label(kind);
                    tree.leaf(format!("browser.plugin.{}", kind.id()), 2, icon, &name, tint, false, Kind::Run { command, params, menu });
                }
            }
        }
        if tree.folder("presets", 1, "Presets", t::TREE_PLUGINS()) {
            // The factory presets, then the user's own (marked: they are saved, renamed and
            // deleted in the plugin's window).
            let own = userpresets::all();
            let factory = presets::FACTORY.iter().map(|preset| (preset.kind, preset.name, ""));
            for (kind, name, mark) in factory.chain(own.iter().map(|(kind, name)| (*kind, name.as_str(), "  (yours)"))) {
                // An instrument's preset goes to the selected channel, an effect's to the first
                // such effect on the selected mixer track; the kind refuses another plugin's
                // preset of the same name.
                let (params, menu) = if kind.is_generator() {
                    (json!({"name": name, "kind": kind.id()}), "Load into selected channel")
                } else {
                    let effects = project.mixer.get(app.session.insert).map(|insert| &insert.effects);
                    let slot = effects.and_then(|fx| fx.iter().position(|slot| slot.plugin.kind == kind)).unwrap_or(0);
                    (json!({"name": name, "kind": kind.id(), "slot": slot}), "Load into selected mixer track")
                };
                let (icon, tint) = look(kind.is_generator());
                let text = format!("{}: {name}{mark}", kind.label());
                let id = format!("browser.preset.{}.{name}", kind.id());
                tree.leaf(id, 2, icon, &text, tint, false, Kind::Run { command: "preset.apply", params, menu });
            }
        }
    }
    if (tab == 0 || tab == 3) && tree.folder("files", 0, "Files", t::TREE_FILES()) {
        if tree.folder("favorites", 1, "Favourites", t::ACCENT()) {
            for path in favorites {
                tree.file("favorite", 2, file_name(path), path, library::kind_of(Path::new(path)));
            }
        }
        if searching {
            if st.found.as_ref().is_none_or(|f| f.query != tree.query || f.roots != roots) {
                st.found = Some(find(app, &tree.query, roots));
            }
            let found = st.found.as_ref();
            for (name, path, kind) in found.into_iter().flat_map(|f| &f.files) {
                tree.file("found", 1, name, path, kind);
            }
            if found.is_some_and(|f| f.truncated) {
                tree.fixed("browser.found.more".into(), 1, Glyph::None, "More in your folders: narrow the search", t::TEXT_DIM(), Kind::Note);
            }
        } else if filtering {
            // The files that carry the tags, wherever they are: no folder is walked for them.
            let files: Vec<String> = tree.tags.keys().filter(|key| !key.starts_with("browser.")).cloned().collect();
            for path in files {
                tree.file("tagged", 1, file_name(&path), &path, library::kind_of(Path::new(&path)));
            }
        } else {
            for root in &roots {
                tree.directory(&app.browser_listing.dirs, root, file_name(root), 1, true);
            }
            tree.fixed("browser.addFolder".into(), 1, Glyph::Add, "Add a folder…", t::TEXT_DIM(), Kind::AddFolder);
        }
    }
    if tree.narrowed() {
        tree.prune();
        if tree.nodes.is_empty() {
            tree.fixed("browser.found.none".into(), 0, Glyph::None, "Nothing matches", t::TEXT_DIM(), Kind::Note);
        }
    }
    tree.nodes
}

/// One row of the tree. The lettering and icon ease towards white under the pointer and step
/// down a pixel while pressed; `cursor` rings the row the keyboard is on and `star` marks a
/// favourite. A row that can be starred shows its star under the pointer, to click
/// (`<row>.star`).
fn row(app: &mut LoopcraftApp, ui: &mut Ui, node: &Node, cursor: bool, star: bool, hint: &str) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
    let payload = node.payload();
    let sense = match node.kind {
        Kind::Note => Sense::hover(),
        _ if payload.is_some() => Sense::click_and_drag(),
        _ => Sense::click(),
    };
    let resp = widgets::hit(app, ui, &node.id, rect, sense, hint);
    widgets::access(app, ui, resp.id, |told| {
        told.set_role(egui::accesskit::Role::TreeItem);
        told.set_label(node.text.as_str());
        // A file has no current one of its own: it is selected as the browser has it selected.
        told.set_selected(node.current || (cursor && matches!(node.kind, Kind::File(..))));
    });
    if let Some(payload) = payload.filter(|_| resp.drag_started_by(egui::PointerButton::Primary)) {
        app.start_drag(payload, &node.text);
    }
    let p = ui.painter().clone();
    let lit = ui.ctx().animate_bool_with_time(resp.id.with("lit"), resp.hovered(), t::motion(0.1));
    let down = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
    // The row under the pointer, and the current one, are filled across.
    if node.current || lit > 0.02 {
        p.rect_filled(rect, 0.0, t::WINDOW_TITLE().gamma_multiply(if node.current { 1.0 } else { lit }));
    }
    if cursor {
        p.rect_stroke(rect.shrink2(vec2(1.0, 1.0)), 3.0, Stroke::new(1.0, t::ACCENT().gamma_multiply(0.75)), egui::StrokeKind::Inside);
    }
    // A row keeps its section's tint: brighter at the top of the tree, a little dimmer down it.
    let color = widgets::tint(node.tint, if node.depth == 0 { 0.12 } else { -0.06 * node.depth.min(2) as f32 });
    let x = rect.left() + GUTTER + node.depth as f32 * INDENT;
    glyph(&p, node.glyph, pos2(x + 14.0, rect.center().y + down), color);
    let mut lettering = rect;
    if let Some(starring) = node.star().filter(|_| star || ui.rect_contains_pointer(rect)) {
        lettering.set_right(rect.right() - 20.0);
        let at = Rect::from_center_size(pos2(rect.right() - 11.0, rect.center().y), egui::Vec2::splat(18.0));
        let hint = if star { "Take it out of the favourites" } else { "Star it: keep it in the Favourites tab" };
        let pressed = widgets::bare_button(app, ui, &format!("{}.star", node.id), at, widgets::Icon::Star, star, t::TEXT_DIM(), hint);
        if pressed.clicked() {
            let (command, params) = starring.toggle();
            app.exec(command, params);
        }
    }
    p.with_clip_rect(lettering).text(pos2(x + 25.0, rect.center().y + down), egui::Align2::LEFT_CENTER, &node.text, font(t::BODY), color);
    resp
}

/// The right-click menu of `node`: the item chosen, if one was. Agents click an item as
/// `<id>.menu.<label>`, the label spelled as [`widgets::menu_id`] has it. A row that can be
/// starred has Add to (or Remove from) favourites, and every row that is a thing has Tags, a
/// submenu that ticks the user's tags on it (`<id>.menu.tags.<tag>`) and makes new ones
/// (`<id>.menu.tags.new`).
fn menu(app: &mut LoopcraftApp, resp: &egui::Response, node: &Node, favorite: bool, tags: &BTreeMap<String, Vec<String>>) -> Option<&'static str> {
    let star: &[&str] = match node.star() {
        Some(_) if favorite => &[UNSTAR],
        Some(_) => &[STAR],
        None => &[],
    };
    let items = match &node.kind {
        Kind::File(_, kind) => {
            let own: &[&str] = match kind.as_str() {
                "audio" => &["Preview", "Load into selected channel", "Add as new channel"],
                "midi" => &["Preview", "Import"],
                "soundfont" => &["Add as new channel"],
                _ => &["Open"],
            };
            // A file in the folder tree is in its folder already.
            let browse: &[&str] = if node.id.starts_with("browser.file.") { &[] } else { &[BROWSE] };
            // The web build has no file manager to show anything in.
            [own, star, browse, if cfg!(target_arch = "wasm32") { &[] } else { &[REVEAL] }].concat()
        }
        // (The web build has no folders to write processed files into.)
        Kind::Dir { root, .. } => {
            [&["Rescan"][..], if cfg!(target_arch = "wasm32") { &[] } else { &[PROCESS] }, if *root { &["Remove folder"] } else { &[] }].concat()
        }
        Kind::Run { menu, .. } if node.taggable() => std::iter::once(*menu).filter(|menu| !menu.is_empty()).chain(star.iter().copied()).collect(),
        _ => return None,
    };
    let mut chosen = None;
    resp.context_menu(|ui| {
        let menu = format!("{}.menu", node.id);
        for item in &items {
            if widgets::menu_item(app, ui, &menu, &widgets::menu_id(item), item, true) {
                chosen = Some(*item);
            }
        }
        if node.taggable() {
            if !items.is_empty() {
                ui.separator();
            }
            let (key, sub) = (node.key(), format!("{menu}.tags"));
            let mut all: Vec<&String> = tags.values().flatten().collect();
            all.sort();
            all.dedup();
            let entry = widgets::sub_menu(ui, "Tags", |ui| {
                let mine = tags.get(key);
                for tag in all {
                    let row = widgets::MenuRow::new(tag.as_str()).mark(widgets::Mark::Tick(mine.is_some_and(|mine| mine.contains(tag))));
                    if widgets::menu_entry(app, ui, &sub, &widgets::menu_id(tag), tag, row, true) {
                        app.exec("browser.tag", json!({"key": key, "tag": tag}));
                    }
                }
                if widgets::menu_item(app, ui, &sub, "new", "New tag…", true) {
                    app.ask("New tag", "", "browser.tag", json!({"key": key, "on": true}));
                }
            });
            widgets::submenu(app, ui, &sub, "Tags", &entry);
        }
    });
    chosen
}

/// Opens the system file manager on a file, selected where the platform can do that.
pub(crate) fn reveal(path: &str) -> std::io::Result<()> {
    // A test's state is its own, and the desktop is not part of it: nothing opens there.
    if loopcraft_engine::scope::isolated() {
        return Ok(());
    }
    let (program, args) = if cfg!(windows) {
        // The file manager there only follows backslashes.
        ("explorer", vec!["/select,".to_string(), path.replace('/', "\\")])
    } else if cfg!(target_os = "macos") {
        ("open", vec!["-R".to_string(), path.to_string()])
    } else {
        ("xdg-open", vec![Path::new(path).parent().map_or_else(|| path.to_string(), |dir| dir.to_string_lossy().into_owned())])
    };
    let mut child = std::process::Command::new(program).args(args).spawn()?;
    // Nobody waits for the file manager, but a child that has exited still has to be collected.
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// Reads a folder into the tree and reports whether its listing was truncated. An unreadable folder closes.
fn list(app: &mut LoopcraftApp, path: &str) -> bool {
    let Some(listed) = app.exec("browser.list", json!({"path": path})) else {
        app.browser_listing.edit().remove(path);
        return false;
    };
    app.browser_listing.edit().insert(path.to_string(), entries(&listed["entries"]));
    listed["truncated"] == true
}

/// Extend a truncated listing with the playable or loadable files immediately around the target.
/// Keep only the closest file on each side while scanning, regardless of the folder's size.
fn neighbours(listed: &mut Vec<Entry>, target: &Path) {
    let Some(parent) = target.parent() else { return };
    let Ok(files) = std::fs::read_dir(parent) else { return };
    let target_name = target.file_name().unwrap_or_default().to_string_lossy();
    let target_key = (target_name.to_lowercase(), target_name.into_owned());
    let (mut before, mut after) = (None, None);
    for file in files.flatten() {
        let name = file.file_name().to_string_lossy().into_owned();
        let order = (name.to_lowercase(), name);
        let slot = match order.cmp(&target_key) {
            std::cmp::Ordering::Less if before.as_ref().is_none_or(|(best, _)| order > *best) => &mut before,
            std::cmp::Ordering::Greater if after.as_ref().is_none_or(|(best, _)| order < *best) => &mut after,
            _ => continue,
        };
        let path = file.path();
        let kind = library::kind_of(&path);
        if !order.1.starts_with('.') && kind != "other" && path.is_file() {
            *slot = Some((order, (path.to_string_lossy().into_owned(), kind.to_owned())));
        }
    }
    let Some(at) = listed.iter().position(|(_, path, _)| Path::new(path) == target) else { return };
    for (index, neighbour) in [(at + 1, after), (at, before)] {
        if let Some(((_, name), (full, kind))) = neighbour
            && !listed.iter().any(|(_, path, _)| path == &full)
        {
            listed.insert(index, (name, full, kind));
        }
    }
}

/// Opens the folder `path` is in, in the Files tree: the search and the tags are cleared, the
/// folders from the added one down to it are read, and the file is selected and brought into view.
/// A file gone, or no longer in any added folder, leaves the browser as it is and says so.
fn browse(app: &mut LoopcraftApp, st: &mut State, path: &str) {
    let target = Path::new(path);
    let mut dir = library::folders().into_iter().filter(|root| target.starts_with(root)).max_by_key(|root| Path::new(root).components().count());
    if let Some(rest) = dir.as_ref().and_then(|root| target.strip_prefix(root).ok())
        && rest.components().count() > MAX_DEPTH + 1
    {
        app.status = format!("{BROWSE}: add a folder closer to {} on the Files tab", file_name(path));
        return;
    }
    // Down the tree, a folder at a time, by the paths the listings give (the rows' ids are made of them).
    let row = loop {
        let Some(at) = dir.take() else { break None };
        // A folder that cannot be read any more is closed, and the walk ends there.
        let truncated = list(app, &at);
        // The step from this folder towards the file: a folder, or the file itself.
        let Some(next) = target.strip_prefix(&at).ok().and_then(|rest| rest.components().next()).map(|step| Path::new(&at).join(step)) else {
            break None;
        };
        let Some(listed) = app.browser_listing.edit().get_mut(&at) else { break None };
        let full = match listed.iter().find(|(_, full, _)| Path::new(full) == next) {
            Some((_, full, _)) => full.clone(),
            // Past the end of a long folder's listing: the step is added in its place among the rest.
            None if next.exists() => {
                let folder = next.is_dir();
                let full = next.to_string_lossy().into_owned();
                let entry = (file_name(&full).to_string(), full.clone(), if folder { "folder" } else { library::kind_of(&next) }.to_string());
                let order = |(name, _, kind): &Entry| (kind != "folder", name.to_lowercase());
                let place = listed.partition_point(|other| order(other) < order(&entry));
                listed.insert(place, entry);
                full
            }
            None => break None,
        };
        if next == target {
            if !next.is_file() {
                break None;
            }
            if truncated && listed.last().is_some_and(|(name, _, _)| name.to_lowercase() == file_name(&full).to_lowercase()) {
                neighbours(listed, &next);
            }
            break Some(full);
        }
        dir = Some(full);
    };
    let Some(row) = row else {
        // What the search found is read again first: reading it clears the status line.
        let query = st.query.trim().to_lowercase();
        st.found = (!query.is_empty()).then(|| find(app, &query, library::folders()));
        app.status = format!("{BROWSE}: {} is no longer in your folders", file_name(path));
        return;
    };
    st.query.clear();
    st.filter.clear();
    app.browser_closed.retain(|key| *key != "files");
    if app.browser_tab != 0 {
        app.browser_tab = 3;
    }
    st.selected = format!("browser.file.{row}");
    st.reveal = true;
}

/// Auditions an audio or MIDI file and keeps what it said about itself for the hint bar: a MIDI
/// file what it holds (tracks, notes, length, tempo), an audio file its decode.
fn preview(app: &mut LoopcraftApp, st: &mut State, path: &str) {
    st.info = app.exec("browser.preview", json!({"path": path})).map(|info| {
        if let Some(summary) = info["summary"].as_str() {
            return (path.to_string(), summary.to_string());
        }
        let channels = match info["channels"].as_u64() {
            Some(1) => "mono".to_string(),
            Some(2) => "stereo".to_string(),
            n => format!("{} channels", n.unwrap_or(0)),
        };
        (path.to_string(), format!("{} · {:.2} s · {} Hz · {channels}", file_name(path), info["seconds"].as_f64().unwrap_or(0.0), info["sample_rate"]))
    });
}

fn file(app: &mut LoopcraftApp, st: &mut State, path: &str, kind: &str, act: Act) {
    match act {
        Act::Open | Act::Menu("Add as new channel" | "Import" | "Open") => {
            app.exec("browser.stopPreview", json!({}));
            app.open_file(path, kind);
        }
        Act::Menu("Load into selected channel") => {
            app.exec("channel.sample", json!({"path": path}));
        }
        Act::Menu(REVEAL) => {
            if let Err(e) = reveal(path) {
                app.status = format!("{REVEAL}: {e}");
            }
        }
        Act::Menu(BROWSE) => browse(app, st, path),
        Act::Arrive | Act::Click | Act::Menu(_) if kind == "audio" || kind == "midi" => preview(app, st, path),
        _ => {}
    }
}

/// Does to a row what a click, a key or its menu asked for.
fn apply(app: &mut LoopcraftApp, st: &mut State, node: &Node, act: Act) {
    // Whether a folder that is `open` should be after `act`.
    let wanted = |open: bool| match act {
        Act::Expand => true,
        Act::Collapse => false,
        _ => !open,
    };
    let under = |dir: &String, path: &str| Path::new(dir).starts_with(path);
    if let (Act::Menu(STAR | UNSTAR), Some(starring)) = (act, node.star()) {
        let (command, params) = starring.toggle();
        app.exec(command, params);
        return;
    }
    match (&node.kind, act) {
        (Kind::File(path, kind), _) => file(app, st, path, kind, act),
        (Kind::Run { command, params, .. }, Act::Click | Act::Open | Act::Menu(_)) => {
            app.exec(command, params.clone());
        }
        (Kind::Dir { path, .. }, Act::Menu(PROCESS)) => crate::audioedit::process(app, path),
        (Kind::Dir { path, .. }, Act::Menu("Remove folder")) => {
            app.exec("browser.removeFolder", json!({"path": path}));
            app.browser_listing.edit().retain(|dir, _| !under(dir, path));
        }
        // Rescan: everything open under it is read again, and so is the search.
        (Kind::Dir { path, .. }, Act::Menu(_)) => {
            let open: Vec<String> = app.browser_listing.dirs.keys().filter(|dir| under(dir, path)).cloned().collect();
            for dir in open {
                list(app, &dir);
            }
            st.found = None;
        }
        (Kind::Dir { path, .. }, Act::Click | Act::Open | Act::Expand | Act::Collapse) => {
            let open = app.browser_listing.dirs.contains_key(path);
            if wanted(open) == open {
            } else if open {
                app.browser_listing.edit().remove(path);
            } else {
                list(app, path);
            }
        }
        (Kind::Folder(key), Act::Click | Act::Open | Act::Expand | Act::Collapse) => {
            let open = !app.browser_closed.contains(key);
            if wanted(open) == open {
            } else if open {
                app.browser_closed.push(key);
            } else {
                app.browser_closed.retain(|k| k != key);
            }
        }
        (Kind::AddFolder, Act::Click | Act::Open) => {
            if let Some(path) = app.pick(crate::FileDialog::ExportFolder) {
                app.exec("browser.addFolder", json!({"path": path}));
            }
        }
        _ => {}
    }
}

/// The search field, in the well `well` of the footer: typing narrows the tree, Esc or the cross
/// clears it. Returns whether it has the keyboard.
fn search(app: &mut LoopcraftApp, ui: &mut Ui, well: Rect, st: &mut State, hovered: bool) -> bool {
    let id = egui::Id::unique("browser.search");
    let p = ui.painter().clone();
    widgets::sunken(&p, well, 1.0, t::INSET_DARK());

    // Tools ▸ Browser find puts the caret here, over everything, with what it was asked to look for.
    let find = app.session.view.tools.find.take();
    if let Some(query) = &find {
        app.browser_tab = 0;
        if !query.is_empty() {
            st.query.clone_from(query);
        }
    }
    // View ▸ Plugin database and Add ▸ Browse presets open the plugins tab on what they name.
    if let Some(place) = app.session.view.tools.place.take() {
        app.browser_tab = 2;
        st.query.clear();
        let (open, closed): (&[&'static str], &[&'static str]) = match place {
            library::Place::Plugins => (&["plugins", "generators", "effects"], &[]),
            library::Place::Presets => (&["plugins", "presets"], &["generators", "effects"]),
        };
        app.browser_closed.retain(|key| !open.contains(key) && !closed.contains(key));
        app.browser_closed.extend(closed);
    }
    // Patterns ▸ Open in project browser: the project tab, with the pattern's row marked.
    if let Some(pattern) = app.session.view.composer.browse.take() {
        app.browser_tab = 1;
        st.query.clear();
        app.browser_closed.retain(|key| !["project", "patterns"].contains(key));
        st.selected = format!("browser.pattern{pattern}");
    }
    let focused = ui.memory(|m| m.has_focus(id));
    let field = Rect::from_min_max(pos2(well.left() + 5.0, well.top()), pos2(well.right() - 16.0, well.bottom()));
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(field).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let edit =
        egui::TextEdit::singleline(&mut st.query).id(id).frame(egui::Frame::NONE).margin(0.0).hint_text("Search…").font(font(14.0)).text_color(t::TEXT());
    let edit = inner.add(edit.desired_width(field.width()));
    app.register("browser.search", edit.rect);
    if edit.hovered() {
        app.hint = widgets::shortcut_hint("Search the project, the plugins and your folders", "tools.browserFind");
    }
    if find.is_some() {
        edit.request_focus();
    }
    // Esc clears the search: from the field (egui has just taken the caret out of it), or over
    // the browser when nothing else is being typed into.
    if (edit.lost_focus() || (hovered && !ui.ctx().egui_wants_keyboard_input())) && ui.input(|i| i.key_pressed(Key::Escape)) {
        st.query.clear();
    }
    if !st.query.is_empty() {
        let r = Rect::from_center_size(pos2(well.right() - 8.0, well.center().y), vec2(14.0, 16.0));
        let resp = widgets::hit(app, ui, "browser.search.clear", r, Sense::click(), "Clear the search (Esc)");
        let stroke = Stroke::new(1.3, widgets::mix(t::TEXT_DIM(), t::TEXT(), widgets::hover(&p, &resp)));
        for side in [-1.0, 1.0] {
            p.line_segment([r.center() - vec2(3.5, 3.5 * side), r.center() + vec2(3.5, 3.5 * side)], stroke);
        }
        if resp.clicked() {
            st.query.clear();
        }
    }
    focused
}

/// The keyboard over the browser: Up and Down walk the rows, Right and Left open and close a
/// folder, Enter loads. Returns the row acted on and what was done to it.
fn keys(ui: &Ui, st: &State, nodes: &[Node], hovered: bool, typing: bool) -> Option<(usize, Act)> {
    // Keys go to whatever is being typed into; from the search field (`typing`) only the ones it has no use for.
    if !hovered || (ui.ctx().egui_wants_keyboard_input() && !typing) {
        return None;
    }
    let pressed = |key| ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key));
    let at = nodes.iter().position(|n| n.id == st.selected);
    let step = isize::from(pressed(Key::ArrowDown)) - isize::from(pressed(Key::ArrowUp));
    if step != 0 {
        let to = at.map_or(0, |i| i.saturating_add_signed(step)).min(nodes.len().checked_sub(1)?);
        return Some((to, Act::Arrive));
    }
    let act = if pressed(Key::Enter) {
        Act::Open
    } else if !typing && pressed(Key::ArrowRight) {
        Act::Expand
    } else if !typing && pressed(Key::ArrowLeft) {
        Act::Collapse
    } else {
        return None;
    };
    Some((at?, act))
}

/// A date as the panel about a file gives it: `2026-10-14 09:30 UTC`.
pub(crate) fn date(secs: u64) -> String {
    // Days to a civil date (H. Hinnant, "chrono-Compatible Low-Level Date Algorithms").
    let (days, rest) = ((secs / 86_400) as i64 + 719_468, secs % 86_400);
    let (era, of_era) = (days.div_euclid(146_097), days.rem_euclid(146_097));
    let year_of_era = (of_era - of_era / 1460 + of_era / 36_524 - of_era / 146_096) / 365;
    let of_year = of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted = (5 * of_year + 2) / 153;
    let day = of_year - (153 * shifted + 2) / 5 + 1;
    let month = if shifted < 10 { shifted + 3 } else { shifted - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {:02}:{:02} UTC", rest / 3600, rest % 3600 / 60)
}

/// A file's size: `512 bytes`, `14.2 KB`, `3.1 MB`.
pub(crate) fn size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} bytes"),
        1024..1_048_576 => format!("{:.1} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// The panel about the file selected, in `panel`: its title, date, size and path (the path wraps).
fn about(app: &mut LoopcraftApp, ui: &Ui, panel: Rect, st: &mut State, path: &str) {
    if st.about.as_ref().is_none_or(|(of, ..)| of != path) {
        let meta = std::fs::metadata(path).ok();
        let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
        st.about =
            Some((path.to_string(), modified.map_or_else(|| "?".into(), |since| date(since.as_secs())), meta.map_or_else(|| "?".into(), |m| size(m.len()))));
    }
    let Some((_, when, how_big)) = &st.about else { return };
    let p = ui.painter().with_clip_rect(panel);
    p.rect_filled(panel, 0.0, t::INSET());
    p.line_segment([panel.left_top(), panel.right_top()], line(t::BORDER()));
    let title = Path::new(path).file_stem().and_then(|stem| stem.to_str()).unwrap_or(path);
    let at = |line: f32| panel.top() + 6.0 + 15.0 * line;
    for (n, (label, value)) in [("Title", title), ("Date", when.as_str()), ("Size", how_big.as_str()), ("Path", "")].into_iter().enumerate() {
        p.text(pos2(panel.left() + 5.0, at(n as f32)), egui::Align2::LEFT_TOP, label, font(13.0), t::TEXT_DIM());
        p.text(pos2(panel.left() + 40.0, at(n as f32)), egui::Align2::LEFT_TOP, value, font(13.0), t::TEXT());
    }
    let wrapped = p.layout(path.to_string(), font(13.0), t::TEXT(), panel.width() - 45.0);
    p.galley(pos2(panel.left() + 40.0, at(3.0)), wrapped, t::TEXT());
    widgets::readout(app, ui, "browser.about", panel, "Selected file", path, "The selected file: its title, date, size and where it is");
}

/// The options key's menu (`browser.options.menu.<item>`): which tab shows, Collapse all, Back,
/// Add a folder and Clear the tags. Returns what was chosen.
fn options(app: &mut LoopcraftApp, ui: &mut Ui, st: &State) -> Option<&'static str> {
    let menu = "browser.options.menu";
    let mut chosen = None;
    widgets::menu_header(ui, "Show");
    for (i, (id, name, ..)) in TABS.into_iter().enumerate() {
        if widgets::menu_entry(app, ui, menu, id, name, widgets::MenuRow::new(name).mark(widgets::Mark::Radio(app.browser_tab == i)), true) {
            app.browser_tab = i;
        }
    }
    ui.separator();
    for (item, label, enabled) in [
        ("collapseAll", "Collapse all", true),
        ("back", "Back", !st.back.is_empty()),
        ("addFolder", "Add a folder…", true),
        ("clearTags", "Clear the tags chosen", !st.filter.is_empty()),
    ] {
        if widgets::menu_item(app, ui, menu, item, label, enabled) {
            chosen = Some(item);
        }
    }
    chosen
}

pub fn show(app: &mut LoopcraftApp, ui: &mut Ui, rect: Rect) {
    let p = ui.painter().clone();
    p.rect_filled(rect, 0.0, t::BROWSER());
    p.line_segment([rect.right_top(), rect.right_bottom()], line(t::BORDER()));
    let mut st: State = ui.data_mut(|d| d.remove_temp(State::id())).unwrap_or_default();

    // The title bar: the options key, Collapse all and Back, then the title.
    let header = Rect::from_min_size(rect.min, vec2(rect.width(), HEADER));
    p.rect_filled(header, 0.0, t::WINDOW_TITLE());
    let key = |x: f32| Rect::from_min_size(pos2(header.left() + x, header.center().y - 9.0), vec2(16.0, 18.0));
    let opts = widgets::bare_button(
        app,
        ui,
        "browser.options",
        key(2.0),
        widgets::Icon::Down,
        false,
        t::TEXT_DIM(),
        "Browser options: which tab shows, collapse all, back, add a folder",
    );
    let mut chosen = egui::Popup::menu(&opts).show(|ui| options(app, ui, &st)).and_then(|shown| shown.inner);
    if widgets::bare_button(app, ui, "browser.collapse", key(17.0), widgets::Icon::Up, false, t::TEXT_DIM(), "Collapse all: close every open folder").clicked()
    {
        chosen = Some("collapseAll");
    }
    let dim = if st.back.is_empty() { t::TEXT_DIM().gamma_multiply(0.4) } else { t::TEXT_DIM() };
    if widgets::bare_button(app, ui, "browser.back", key(33.0), widgets::Icon::Left, false, dim, "Back: to the row selected before").clicked() {
        chosen = Some("back");
    }
    p.text(header.left_center() + vec2(52.0, 0.0), egui::Align2::LEFT_CENTER, "Browser", t::display(14.0), t::TEXT_DIM());
    // The row Back went to is brought into view.
    let mut went_back = false;
    match chosen {
        Some("collapseAll") => {
            app.browser_closed = SECTIONS.to_vec();
            app.browser_listing.edit().clear();
        }
        Some("back") => {
            if let Some(before) = st.back.pop() {
                st.selected = before;
                went_back = true;
            }
        }
        Some("addFolder") => {
            if let Some(path) = app.pick(crate::FileDialog::ExportFolder) {
                app.exec("browser.addFolder", json!({"path": path}));
            }
        }
        Some("clearTags") => st.filter.clear(),
        _ => {}
    }

    // A row of tabs, each a glyph: the one shown is outlined in the accent.
    let tabs = Rect::from_min_size(header.left_bottom() + vec2(0.0, 1.0), vec2(rect.width(), 35.0));
    p.rect_filled(tabs, 0.0, t::INSET());
    let pitch = ((rect.width() - 8.0) / TABS.len() as f32).min(42.0);
    for (i, (id, name, glyph, hint)) in TABS.into_iter().enumerate() {
        let active = app.browser_tab == i;
        let r = Rect::from_center_size(pos2(tabs.left() + 4.0 + pitch * (i as f32 + 0.5), tabs.center().y), vec2((pitch - 4.0).min(36.0), 30.0));
        let resp = widgets::hit(app, ui, &format!("browser.tab.{id}"), r, Sense::click(), hint);
        widgets::access(app, ui, resp.id, |told| {
            told.set_role(egui::accesskit::Role::Tab);
            told.set_label(name);
            told.set_selected(active);
        });
        let lit = ui.ctx().animate_bool_with_time(resp.id.with("lit"), resp.hovered() || active, t::motion(0.1));
        if active {
            p.rect_stroke(r, t::RADIUS_SMALL, Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
        }
        let down = if resp.is_pointer_button_down_on() { 1.0 } else { 0.0 };
        let glyph_at = Rect::from_center_size(r.center() + vec2(0.0, down), egui::Vec2::splat(18.0));
        widgets::icon(&p, glyph, glyph_at, widgets::mix(widgets::tint(t::KNOB_MARK(), -0.25), t::KNOB_MARK(), lit));
        if resp.clicked() {
            app.browser_tab = i;
        }
    }

    // Keys and the hint bar are the browser's while the pointer is on it and no menu is open.
    let hovered = ui.rect_contains_pointer(rect) && !egui::Popup::is_any_open(ui.ctx());
    // What the last audition said about the file stays in the hint bar while the pointer is here.
    if hovered && let Some((_, info)) = &st.info {
        app.hint.clone_from(info);
    }

    // The footer: the tags, the search field, the selected row's folder and the search key.
    let bar = Rect::from_min_max(pos2(rect.left(), rect.bottom() - FOOTER), rect.max - vec2(1.0, 0.0));
    p.rect_filled(bar, 0.0, t::WINDOW_TITLE());
    let y = bar.center().y;
    let tag_key = Rect::from_min_size(pos2(bar.left() + 4.0, y - 10.0), vec2(41.0, 20.0));
    let find = Rect::from_min_size(pos2(bar.right() - 24.0, y - 10.5), vec2(21.0, 21.0));
    let folder = Rect::from_min_size(pos2(find.left() - 17.0, y - 7.0), vec2(14.0, 14.0));
    let well = Rect::from_min_max(pos2(tag_key.right() + 4.0, y - 10.0), pos2(folder.left() - 4.0, y + 10.0));
    let tagged = !st.filter.is_empty();
    let resp = widgets::hit(app, ui, "browser.tags", tag_key, Sense::click(), "Tags: show only what carries the tags you choose (tag a row from its menu)");
    let near = widgets::hover(&p, &resp);
    let face = if tagged { widgets::mix(t::ACCENT(), widgets::accent_light(), near) } else { widgets::mix(t::BUTTON(), t::HAIRLINE(), 0.35 * near) };
    p.rect_filled(tag_key, 3.0, face);
    p.text(tag_key.center(), egui::Align2::CENTER_CENTER, "TAGS", font(11.0), if tagged { t::TEXT_DARK() } else { t::TEXT() });
    let mut all: Vec<String> = library::tags().into_values().flatten().collect();
    all.sort();
    all.dedup();
    egui::Popup::menu(&resp).show(|ui| {
        widgets::menu_header(ui, if all.is_empty() { "No tags yet: tag a row from its menu" } else { "Show what carries" });
        for tag in &all {
            let on = st.filter.contains(tag);
            let row = widgets::MenuRow::new(tag.as_str()).mark(widgets::Mark::Tick(on));
            if widgets::menu_entry(app, ui, "browser.tags.menu", &widgets::menu_id(tag), tag, row, true) {
                if on {
                    st.filter.retain(|chosen| chosen != tag);
                } else {
                    st.filter.push(tag.clone());
                }
            }
        }
        ui.separator();
        if widgets::menu_item(app, ui, "browser.tags.menu", "clear", "Clear", !st.filter.is_empty()) {
            st.filter.clear();
        }
    });
    // (A tag that is gone narrows nothing.)
    st.filter.retain(|tag| all.contains(tag));
    let typing = search(app, ui, well, &mut st, hovered);
    if widgets::bare_button(app, ui, "browser.find", find, widgets::Icon::Search, false, t::TEXT_DIM(), &widgets::shortcut_hint("Search", "tools.browserFind"))
        .clicked()
    {
        ui.memory_mut(|m| m.request_focus(egui::Id::unique("browser.search")));
    }
    let favorites = library::favorites();
    let nodes = tree(app, &mut st, &favorites);
    let selected = nodes.iter().find(|node| node.id == st.selected);
    let place = match selected.map(|node| &node.kind) {
        Some(Kind::File(path, _) | Kind::Dir { path, .. }) => Some(path.clone()),
        _ => None,
    };
    if !cfg!(target_arch = "wasm32") {
        let hint = "Show the selected file or folder in the file manager";
        let ink = if place.is_some() { t::TEXT_DIM() } else { t::TEXT_DIM().gamma_multiply(0.4) };
        if widgets::bare_button(app, ui, "browser.reveal", folder, widgets::Icon::Folder, false, ink, hint).clicked()
            && let Some(path) = &place
            && let Err(e) = reveal(path)
        {
            app.status = format!("{REVEAL}: {e}");
        }
    }
    // A file on disk selected: the panel about it over the footer.
    let mut foot = bar.top();
    if let Some(Kind::File(path, _)) = selected.map(|node| &node.kind) {
        let panel = Rect::from_min_max(pos2(rect.left(), bar.top() - ABOUT), pos2(rect.right() - 1.0, bar.top()));
        about(app, ui, panel, &mut st, path);
        foot = panel.top();
    }
    // A file whose folder was just opened is centred, with its neighbours around it.
    let centre = std::mem::take(&mut st.reveal);
    let reveal_row = nodes.iter().position(|node| (went_back || centre) && node.id == st.selected);
    let key = keys(ui, &st, &nodes, hovered, typing);
    let mut act = key;
    let tags = library::tags();

    let body = Rect::from_min_max(tabs.left_bottom() + vec2(0.0, 4.0), pos2(rect.right() - 1.0, foot - 2.0));
    let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(body));
    inner.spacing_mut().item_spacing.y = 0.0;
    let items = library::favorite_items();
    let mut area = egui::ScrollArea::vertical().id_salt("browser").auto_shrink(false);
    if let Some(to) = reveal_row.filter(|_| centre) {
        // Position the viewport before show_rows chooses which files to draw.
        let offset = (to as f32 + 0.5) * ROW - body.height() * 0.5;
        let max_offset = (nodes.len() as f32 * ROW - body.height()).max(0.0);
        area = area.vertical_scroll_offset(offset.clamp(0.0, max_offset));
    }
    let scroll = area.show_rows(&mut inner, ROW, nodes.len(), |ui, rows| {
        // Bring the keyboard or Back destination into view even when its row is off screen.
        if let Some(to) = reveal_row.filter(|_| !centre).or(match key {
            Some((to, Act::Arrive)) => Some(to),
            _ => None,
        }) {
            let top = ui.max_rect().top() + (to as f32 - rows.start as f32) * ROW;
            ui.scroll_to_rect(Rect::from_min_size(pos2(ui.max_rect().left(), top), vec2(1.0, ROW)), None);
        }
        for (i, node) in nodes.iter().enumerate().take(rows.end).skip(rows.start) {
            let path = if let Kind::File(path, _) = &node.kind { path.as_str() } else { "" };
            let favorite = node.star().is_some_and(|star| star.on(&app.session.project, &favorites, &items));
            // A file says where it is; the one just auditioned, what it holds.
            let hint = st.info.as_ref().filter(|(of, _)| of == path).map_or(node.hint(), |(_, info)| info);
            let resp = row(app, ui, node, node.id == st.selected, favorite, hint);
            // The keyboard, and a screen reader, follow the file to its folder (the row they were on has gone).
            if centre && reveal_row == Some(i) && (app.focus.heard || ui.memory(|m| m.focused().is_some())) {
                resp.request_focus();
            }
            if let Some(item) = menu(app, &resp, node, favorite, &tags) {
                act = Some((i, Act::Menu(item)));
            } else if resp.double_clicked() {
                act = Some((i, Act::Open));
            } else if resp.clicked() {
                act = Some((i, Act::Click));
            }
        }
    });
    let selection = act.and_then(|(i, _)| nodes.get(i)).filter(|node| node.id != st.selected).or(selected.filter(|_| went_back));
    if selection.is_some_and(|node| matches!(node.kind, Kind::File(..))) {
        app.exec("browser.stopPreview", json!({}));
        st.info = None;
    }
    if let Some((i, act)) = act
        && let Some(node) = nodes.get(i)
    {
        // Back goes to the row selected before this one.
        if st.selected != node.id && !st.selected.is_empty() {
            st.back.push(std::mem::take(&mut st.selected));
            let over = st.back.len().saturating_sub(MAX_BACK);
            st.back.drain(..over);
        }
        st.selected.clone_from(&node.id);
        apply(app, &mut st, node, act);
        if st.reveal {
            // The folder can be much longer than the results. Discard their scroll bounds and momentum.
            egui::scroll_area::State::default().store(ui.ctx(), scroll.id);
        }
    }
    ui.data_mut(|d| d.insert_temp(State::id(), st));
}

/// The row the browser has selected, by id (for tests, which have no other way to it).
#[cfg(test)]
pub(crate) fn selected(ctx: &egui::Context) -> String {
    ctx.data(|d| d.get_temp::<State>(State::id())).map(|st| st.selected).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_that_is_kept_follows_what_it_shows() {
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 800.0)).build_eframe(|_| LoopcraftApp::new(loopcraft_engine::Session::default()));
        // The rows of the tree as the last frame kept it: (id, whether it is the current one).
        let rows = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>| {
            h.run_steps(2);
            let kept = h.ctx.data(|d| d.get_temp::<State>(State::id())).and_then(|st| st.tree).expect("a tree is kept between frames");
            kept.1.iter().map(|node| (node.id.clone(), node.current)).collect::<Vec<_>>()
        };
        let has = |rows: &[(String, bool)], id: &str, current: bool| rows.contains(&(id.to_string(), current));
        let before = rows(&mut h);
        assert!(has(&before, "browser.channel0", true) && has(&before, "browser.channel2", false) && !has(&before, "browser.history.0", true));
        // The selection moves, the project changes, a section closes, the tab changes: each shows in the next frame.
        h.state_mut().session.execute("channel.select", &json!({"channel": 2})).unwrap();
        let selected = rows(&mut h);
        assert!(has(&selected, "browser.channel2", true) && has(&selected, "browser.channel0", false));
        h.state_mut().session.execute("channel.step", &json!({"channel": 0, "step": 4})).unwrap();
        assert!(has(&rows(&mut h), "browser.history.0", true));
        h.state_mut().session.execute("edit.undo", &json!({})).unwrap();
        assert!(has(&rows(&mut h), "browser.history.redo0", false));
        h.state_mut().browser_closed.push("channels");
        assert!(!rows(&mut h).iter().any(|(id, _)| id.starts_with("browser.channel")));
        h.state_mut().browser_tab = 2;
        let plugins = rows(&mut h);
        assert!(plugins.iter().all(|(id, _)| !id.starts_with("browser.pattern")) && plugins.iter().any(|(id, _)| id.starts_with("browser.plugin.")));
    }

    #[test]
    fn an_audio_file_dropped_on_a_convolution_reverb_becomes_its_impulse_response() {
        let (audio, midi) = (DragPayload::File("hall.wav".into(), "audio".into()), DragPayload::File("song.mid".into(), "midi".into()));
        assert_eq!(audio.on_effect(PluginKind::Convolution, 2, 1), Some(("mixer.effect", json!({"insert": 2, "slot": 1, "sample": "hall.wav"}))));
        assert!(midi.on_effect(PluginKind::Convolution, 2, 1).is_none() && audio.on_effect(PluginKind::Reverb, 2, 1).is_none());
    }

    #[test]
    fn search_takes_the_keyboard_and_the_arrows_walk_the_rows() {
        // On the tiled desk, where the rack, the mixer and the playlist are all in sight to drop onto.
        let mut session = loopcraft_engine::Session::default();
        crate::rig::tiled(&mut session);
        let mut h = egui_kittest::Harness::builder().with_size(vec2(1200.0, 800.0)).build_eframe(|_| LoopcraftApp::new(session));
        let state = |h: &egui_kittest::Harness<'_, LoopcraftApp>| h.ctx.data(|d| d.get_temp::<State>(State::id())).unwrap_or_default();
        h.run_steps(3);

        // Typing in the search field narrows the tree and plays nothing on the typing keyboard.
        h.state_mut().session.execute("tools.browserFind", &json!({})).unwrap();
        h.run_steps(3);
        h.event(egui::Event::Text("zzzz".into()));
        h.key_down(Key::Z);
        h.run_steps(3);
        assert_eq!(state(&h).query, "zzzz");
        assert!(h.state().held.is_empty(), "no note while the search field has the caret");
        assert!(h.state().last_widgets.iter().any(|(id, _)| id == "browser.found.none"));
        h.key_up(Key::Z);
        // Esc clears the search and hands the keyboard back.
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(state(&h).query, "");
        h.key_down(Key::X);
        h.run_steps(3);
        assert_eq!(h.state().held.len(), 1, "and the typing keyboard plays again");
        h.key_up(Key::X);

        // With the pointer over the browser, Up and Down walk the rows; Left and Right close and open a folder.
        h.hover_at(pos2(100.0, 400.0));
        for (key, selected, closed) in [
            (Key::ArrowDown, "browser.folder.project", false),
            (Key::ArrowDown, "browser.folder.patterns", false),
            (Key::ArrowLeft, "browser.folder.patterns", true),
            (Key::ArrowRight, "browser.folder.patterns", false),
            (Key::ArrowUp, "browser.folder.project", false),
        ] {
            h.key_press(key);
            h.run_steps(3);
            assert_eq!((state(&h).selected.as_str(), h.state().browser_closed.contains(&"patterns")), (selected, closed), "{key:?}");
        }

        // A SoundFont in an added folder: its menu has no preview, and opening it adds a channel that plays it.
        let dir = std::env::temp_dir().join(format!("loopcraft-ui-browser-sf2-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("Keys.sf2"), b"RIFF").unwrap();
        // A tenth of a second of 16-bit mono, for the drags further down.
        let (rate, frames) = (48_000u32, 4_800u32);
        let mut wav = [&b"RIFF"[..], &(36 + frames * 2).to_le_bytes(), b"WAVEfmt ", &16u32.to_le_bytes(), &1u16.to_le_bytes(), &1u16.to_le_bytes()].concat();
        wav.extend(
            [&rate.to_le_bytes()[..], &(rate * 2).to_le_bytes(), &2u16.to_le_bytes(), &16u16.to_le_bytes(), b"data", &(frames * 2).to_le_bytes()].concat(),
        );
        wav.extend((0..frames).flat_map(|i| (((i as f32 * 0.05).sin() * 9000.0) as i16).to_le_bytes()));
        for name in ["Boom.wav", "Tick.wav"] {
            std::fs::write(dir.join(name), &wav).unwrap();
        }
        let folder = dir.to_string_lossy().into_owned();
        h.state_mut().session.execute("browser.addFolder", &json!({"path": folder})).unwrap();
        h.state_mut().browser_tab = 3;
        h.run_steps(3);
        // A click on the row whose id ends in `tail`.
        let click = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, tail: &str, button: egui::PointerButton| {
            let at = h.state().widgets.iter().find(|(id, _)| id.ends_with(tail)).unwrap_or_else(|| panic!("no row '…{tail}'")).1.center();
            h.event(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE });
            }
            h.run_steps(3);
        };
        click(&mut h, &format!("browser.dir.{folder}"), egui::PointerButton::Primary);
        click(&mut h, "Keys.sf2", egui::PointerButton::Secondary);
        let items: Vec<&str> = h.state().widgets.iter().filter_map(|(id, _)| id.split_once("Keys.sf2.menu.").map(|(_, item)| item)).collect();
        assert_eq!(items.first().copied(), Some("addAsNewChannel"), "{items:?}");
        assert!(!items.contains(&"preview") && !items.contains(&"loadIntoSelectedChannel"), "{items:?}");
        h.key_press(Key::Escape);
        h.run_steps(3);
        let channels = h.state().session.project.channels.len();
        // Enter opens the selected row, as a double-click does (the harness's frames are too far apart for one).
        click(&mut h, "Keys.sf2", egui::PointerButton::Primary);
        h.key_press(Key::Enter);
        h.run_steps(3);
        let project = &h.state().session.project;
        let added = project.channels.last().unwrap();
        assert_eq!(project.channels.len(), channels + 1);
        assert_eq!((added.name.as_str(), added.plugin.kind), ("Keys", loopcraft_project::PluginKind::SoundFont));
        assert!(added.plugin.sample.ends_with("Keys.sf2"), "{}", added.plugin.sample);

        // Rows drag out of the browser. The press, the way there a frame at a time, and the release.
        let rect = |h: &egui_kittest::Harness<'_, LoopcraftApp>, tail: &str| {
            h.state().widgets.iter().rev().find(|(id, _)| id.ends_with(tail)).unwrap_or_else(|| panic!("no control '…{tail}'")).1
        };
        let drag = |h: &mut egui_kittest::Harness<'_, LoopcraftApp>, tail: &str, onto: &str, off_centre: egui::Vec2| {
            let (from, to) = (rect(h, tail).center(), rect(h, onto).center() + off_centre);
            h.event(egui::Event::PointerMoved(from));
            h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
            for step in 1..=6 {
                h.step();
                h.event(egui::Event::PointerMoved(from + (to - from) * (step as f32 / 6.0)));
            }
            h.step();
            assert!(h.state().drag.is_some(), "'…{tail}' is being dragged");
            h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
            h.run_steps(3);
            assert!(h.state().drag.is_none());
        };
        let names = |h: &egui_kittest::Harness<'_, LoopcraftApp>| h.state().session.project.channels.iter().map(|c| c.name.clone()).collect::<Vec<_>>();
        // An audio file let go between the second and third rows is a new sampler channel there.
        drag(&mut h, "Boom.wav", "rack.1.name", vec2(0.0, 14.0));
        assert_eq!(names(&h), ["Kick", "Clap", "Boom", "Hat", "Snare", "Keys"]);
        // On the middle of a sampler's row it replaces the sample; on a drum synth's it cannot, and is a new channel.
        drag(&mut h, "Tick.wav", "rack.2.name", egui::Vec2::ZERO);
        let project = h.state().session.project.clone();
        assert!(project.channels.len() == 6 && project.channels[2].plugin.sample.ends_with("Tick.wav"), "{:?}", names(&h));
        drag(&mut h, "Tick.wav", "rack.0.name", egui::Vec2::ZERO);
        assert_eq!(names(&h)[..2], ["Kick", "Tick"]);
        // A SoundFont only loads into a SoundFont player; anywhere else it brings its own.
        drag(&mut h, "Keys.sf2", "rack.3.name", egui::Vec2::ZERO);
        assert_eq!((names(&h).len(), names(&h)[4].as_str()), (8, "Keys"));
        // On the playlist an audio file is a channel and its clip on the track and the beat under the pointer.
        let (ruler, track) = (rect(&h, "playlist.ruler"), rect(&h, "playlist.track2.name"));
        let beat = crate::playlist::View::default().px_per_tick * 96.0;
        drag(&mut h, "Boom.wav", "playlist.track2.name", vec2(ruler.left() + 2.3 * beat - track.center().x, 0.0));
        let project = h.state().session.project.clone();
        let (clip, take) = (project.clips.last().unwrap(), project.channels.last().unwrap());
        assert_eq!((project.channels.len(), take.name.as_str(), clip.track, clip.start), (9, "Boom", 2, 192));
        assert_eq!(clip.source, loopcraft_project::ClipSource::Audio { channel: take.id });
        // Outside any panel that takes it, a drag does nothing.
        drag(&mut h, "Boom.wav", "browser.search", egui::Vec2::ZERO);
        assert_eq!(h.state().session.project.channels.len(), 9);

        // A pattern goes onto the playlist as a clip of it; an instrument onto the rack, an effect onto a mixer track.
        h.state_mut().browser_tab = 0;
        h.state_mut().browser_closed.extend(["files", "channels", "history", "generators"]);
        h.run_steps(3);
        drag(&mut h, "browser.pattern0", "playlist.track4.name", vec2(ruler.left() + 4.1 * beat - track.center().x, 0.0));
        let project = h.state().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((clip.track, clip.start, &clip.source), (4, 384, &loopcraft_project::ClipSource::Pattern { index: 0 }));
        drag(&mut h, "browser.plugin.reverb", "mixer.2.volume", egui::Vec2::ZERO);
        let project = h.state().session.project.clone();
        assert_eq!(project.mixer[2].effects.iter().map(|fx| fx.plugin.kind).collect::<Vec<_>>(), [PluginKind::Reverb]);
        // An effect is nothing to the rack, and an instrument nothing to the mixer.
        drag(&mut h, "browser.plugin.reverb", "rack.0.name", egui::Vec2::ZERO);
        h.state_mut().browser_closed.retain(|key| *key != "generators");
        h.state_mut().browser_closed.push("effects");
        h.run_steps(3);
        drag(&mut h, "browser.plugin.pluck", "mixer.2.volume", egui::Vec2::ZERO);
        let project = h.state().session.project.clone();
        assert_eq!((project.channels.len(), project.mixer[2].effects.len()), (9, 1));
        drag(&mut h, "browser.plugin.pluck", "rack.0.name", vec2(0.0, -14.0));
        assert_eq!((names(&h).len(), names(&h)[0].as_str()), (10, "Pluck"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_preset_row_never_loads_another_plugins_preset_of_the_same_name() {
        crate::rig::scratch_data();
        let mut s = loopcraft_engine::Session::default();
        let channel = s.execute("channel.add", &json!({"kind": "additive"})).unwrap()["channel"].as_u64().unwrap() as usize;
        s.execute("channel.select", &json!({"channel": channel})).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "multiband"})).unwrap();
        s.execute("mixer.select", &json!({"insert": 1})).unwrap();
        let mut rig = crate::rig::Rig::with(s, 1.0 / 60.0);
        let before = rig.app().session.project.clone();
        for (query, row) in [("bell", "browser.preset.fm.Bell"), ("loud", "browser.preset.limiter.Loud")] {
            rig.run("tools.browserFind", json!({"query": query}));
            rig.frames(3);
            rig.click(row);
            assert_eq!(*rig.app().session.project, *before, "{row} loaded another plugin's preset");
            assert!(!rig.app().status.is_empty(), "{row} says why");
        }
        // The rows of the plugins that are there load their own.
        rig.click("browser.preset.multiband.Loud");
        rig.run("tools.browserFind", json!({"query": "bell"}));
        rig.frames(3);
        rig.click("browser.preset.additive.Bell");
        let project = &rig.app().session.project;
        assert!(project.mixer[1].effects[0].plugin != before.mixer[1].effects[0].plugin, "{}", rig.app().status);
        assert!(project.channels[channel].plugin != before.channels[channel].plugin, "{}", rig.app().status);
    }

    #[test]
    fn automation_clips_are_listed_searched_starred_and_dragged_onto_the_playlist() {
        crate::rig::scratch_data();
        let mut session = loopcraft_engine::Session::default();
        session.execute("automation.add", &json!({"target": {"type": "insert-volume", "insert": 2}, "name": "Fade in"})).unwrap();
        let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        assert!(rig.has("browser.folder.automation") && rig.has("browser.automation0"));

        // A click opens the clip in its editor, and its row is the current one.
        rig.click("browser.automation0");
        assert_eq!(rig.app().session.view.automation.clip, Some(0));
        rig.run("automation.edit", json!({"open": false}));

        // A search finds it by its name, and leaves it out when it does not match.
        rig.run("tools.browserFind", json!({"query": "fade"}));
        rig.frames(3);
        assert!(rig.has("browser.automation0") && !rig.has("browser.pattern0"));
        rig.run("tools.browserFind", json!({"query": "zzzz"}));
        rig.frames(3);
        assert!(!rig.has("browser.automation0") && rig.has("browser.found.none"));
        rig.key("Escape");
        assert!(rig.has("browser.automation0") && rig.has("browser.pattern0"));

        // Dragged onto the playlist grid it is a clip of it on the track and the beat let go on, in one undo step.
        let (ruler, track) = (rig.rect("playlist.ruler"), rig.rect("playlist.track4.name"));
        let beat = crate::playlist::View::default().px_per_tick * 96.0;
        let (clips, steps) = (rig.app().session.project.clips.len(), rig.app().session.history().0.len());
        let on_grid = pos2(ruler.left() + 4.1 * beat, track.center().y);
        assert!(rig.rect("playlist.grid").contains(on_grid));
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": [on_grid.x, on_grid.y]}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!(project.clips.len(), clips + 1);
        assert_eq!((clip.track, clip.start, &clip.source), (4, 384, &loopcraft_project::ClipSource::Automation { index: 0 }));
        assert_eq!(rig.app().session.history().0.len(), steps + 1);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // Onto a track's name, the same on that track at the start of the song.
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": "playlist.track3.name"}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((project.clips.len(), clip.track, clip.start, &clip.source), (clips + 1, 3, 0, &loopcraft_project::ClipSource::Automation { index: 0 }));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // Anywhere on a track's header: below the name of a tall track, too.
        rig.run("playlist.trackHeight", json!({"track": 5, "height": "large"}));
        let (head, name) = (rig.rect("playlist.track5.head"), rig.rect("playlist.track5.name"));
        let below = head.center();
        assert!(below.y > name.bottom() + 4.0, "{head:?} {name:?}");
        let clips = rig.app().session.project.clips.len();
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": [below.x, below.y]}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((project.clips.len(), clip.track, &clip.source), (clips + 1, 5, &loopcraft_project::ClipSource::Automation { index: 0 }));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // And in the strip between the header and the grid.
        let grid = rig.rect("playlist.grid");
        let edge = pos2(grid.left() - 3.0, head.center().y);
        assert!(edge.x > head.right() - 12.0, "{head:?} {grid:?}");
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": [edge.x, edge.y]}));
        let project = rig.app().session.project.clone();
        assert_eq!((project.clips.len(), project.clips.last().map(|c| c.track)), (clips + 1, Some(5)));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);

        // Its menu stars it in the project, and the Favourites tab keeps it.
        rig.run("automation.add", json!({"target": {"type": "tempo"}, "name": "Tempo ramp"}));
        rig.send("ui.click", json!({"id": "browser.automation1", "button": "secondary"}));
        rig.click("browser.automation1.menu.addToFavourites");
        let starred = |rig: &crate::rig::Rig| rig.app().session.project.automation.iter().map(|a| (a.name.clone(), a.favorite)).collect::<Vec<_>>();
        assert_eq!(starred(&rig), [("Fade in".to_string(), false), ("Tempo ramp".to_string(), true)]);
        assert!(library::favorite_items().iter().all(|item| !item.starts_with("browser.automation")), "kept in the project, not per user");
        rig.click("browser.tab.favorites");
        assert!(rig.has("browser.automation1") && !rig.has("browser.automation0"));
        // Deleting the clip before it keeps the star on the clip, now in the first place.
        rig.run("automation.remove", json!({"automation": 0}));
        rig.frames(3);
        assert_eq!(starred(&rig), [("Tempo ramp".to_string(), true)]);
        assert!(rig.has("browser.automation0") && !rig.has("browser.automation1"));
        // Another project's clip in the same place is not starred.
        rig.run("file.new", json!({}));
        rig.run("automation.add", json!({"target": {"type": "tempo"}, "name": "Other"}));
        rig.frames(3);
        assert!(!rig.app().session.project.automation[0].favorite && !rig.has("browser.automation0"));
        assert!(rig.has("browser.favorites.none"));
    }

    #[test]
    fn a_search_result_opens_its_own_folder_in_the_tree() {
        let dir = crate::rig::sandbox("browser-browse");
        let root = dir.join("Samples");
        let (drums, acoustic) = (root.join("Drums"), root.join("Drums").join("Acoustic"));
        std::fs::create_dir_all(&acoustic).unwrap();
        std::fs::create_dir_all(root.join("Other")).unwrap();
        for file in [drums.join("kick.wav"), drums.join("snare.wav"), acoustic.join("kick.wav"), acoustic.join("ride.wav")] {
            crate::tests_journeys::write_wav(&file, 4_800, |i| (i as f32 * 0.05).sin() * 0.3);
        }
        let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
        let (first, second, ride) = (text(drums.join("kick.wav")), text(acoustic.join("kick.wav")), text(acoustic.join("ride.wav")));
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("browser.addFolder", json!({"path": text(root.clone())}));
        // Both kicks tagged and the tree narrowed to the tag, then searched for: two results, the nearer first.
        for kick in [&first, &second] {
            rig.run("browser.tag", json!({"key": kick, "tag": "Kicks"}));
        }
        rig.click("browser.tags");
        rig.click("browser.tags.menu.kicks");
        rig.run("tools.browserFind", json!({"query": "kick"}));
        rig.frames(3);
        let state = |rig: &crate::rig::Rig| rig.h.ctx.data(|d| d.get_temp::<State>(State::id())).unwrap_or_default();
        let found: Vec<String> = state(&rig).found.map(|f| f.files.into_iter().map(|(_, path, _)| path).collect()).unwrap_or_default();
        assert_eq!(found, [first.clone(), second.clone()]);
        assert!(!rig.has(&format!("browser.file.{ride}")), "the neighbours are not listed yet");

        let before = (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len());
        let row = format!("browser.found.{second}");
        rig.send("ui.click", json!({"id": row, "button": "secondary"}));
        rig.click(&format!("{row}.menu.openContainingFolder"));
        // Its own folder is open, with the file selected and in view, and nothing else searched or narrowed.
        let st = state(&rig);
        assert_eq!((st.selected, st.query.as_str(), st.filter.len()), (format!("browser.file.{second}"), "", 0));
        assert!(rig.has(&format!("browser.file.{second}")) && rig.has(&format!("browser.file.{ride}")));
        let mut open: Vec<String> = rig.app().browser_listing.dirs.keys().cloned().collect();
        open.sort();
        assert_eq!(open, [text(root.clone()), text(drums.clone()), text(acoustic.clone())]);
        assert_eq!(before, (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len()));
        // A screen reader hears the same: of the two kicks now listed, the opened one is the selected
        // tree item, and the keyboard is on it.
        use egui_kittest::kittest::{NodeT, Queryable};
        let told: Vec<(Option<bool>, bool)> = rig
            .h
            .query_all_by_role_and_label(egui::accesskit::Role::TreeItem, "kick.wav")
            .map(|node| (node.accesskit_node().is_selected(), node.is_focused()))
            .collect();
        assert_eq!(told.len(), 2, "{told:?}");
        assert_eq!(told.iter().filter(|(selected, _)| *selected == Some(true)).count(), 1, "{told:?}");
        assert!(told.iter().all(|(selected, focused)| (*selected == Some(true)) == *focused), "{told:?}");
        assert_eq!(rig.h.ctx.memory(|m| m.focused()), Some(egui::Id::unique(format!("browser.file.{second}"))));
        let neighbour = rig.h.get_by_role_and_label(egui::accesskit::Role::TreeItem, "ride.wav");
        assert_eq!(neighbour.accesskit_node().is_selected(), Some(false));
        // A neighbour is a click away from being heard.
        rig.click(&format!("browser.file.{ride}"));
        assert_eq!(state(&rig).info.map(|(of, _)| of), Some(ride));

        // A folder taken away since the search: the browser says so and stays as it is.
        rig.run("tools.browserFind", json!({"query": "kick"}));
        rig.click("browser.tab.files");
        std::fs::remove_dir_all(&acoustic).unwrap();
        rig.send("ui.click", json!({"id": row, "button": "secondary"}));
        rig.click(&format!("{row}.menu.openContainingFolder"));
        // The search is read again (the gone file leaves it) and the message stays.
        assert!(rig.app().status.contains("no longer in your folders"), "{}", rig.app().status);
        assert!(!rig.has(&row) && rig.has(&format!("browser.found.{first}")));
        let st = state(&rig);
        assert_eq!((st.query.as_str(), st.selected), ("kick", row.clone()));
        assert_eq!(before, (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len()));

        // The other cached kick is now a directory with the very same path.
        std::fs::remove_file(&first).unwrap();
        std::fs::create_dir(&first).unwrap();
        let replaced = format!("browser.found.{first}");
        rig.send("ui.click", json!({"id": replaced, "button": "secondary"}));
        rig.click(&format!("{replaced}.menu.openContainingFolder"));
        assert!(rig.app().status.contains("no longer in your folders"));
        let st = state(&rig);
        assert_eq!((st.query.as_str(), &st.selected), ("kick", &replaced));
        assert!(!rig.has(&replaced));

        // Searched for, then its folder opened from the result.
        let open = |rig: &mut crate::rig::Rig, query: &str, path: &str| {
            rig.run("tools.browserFind", json!({"query": query}));
            rig.click("browser.tab.files");
            let row = format!("browser.found.{path}");
            rig.send("ui.click", json!({"id": row, "button": "secondary"}));
            rig.click(&format!("{row}.menu.openContainingFolder"));
            assert_eq!(state(&*rig).selected, format!("browser.file.{path}"));
            assert!(rig.has(&format!("browser.file.{path}")), "{path} is in view");
        };
        // As deep as a search looks: eight folders below the added one.
        let deep = (1..=8).fold(root.clone(), |dir, level| dir.join(format!("Level {level}")));
        std::fs::create_dir_all(&deep).unwrap();
        for name in ["tom.wav", "conga.wav"] {
            crate::tests_journeys::write_wav(&deep.join(name), 4_800, |i| (i as f32 * 0.05).sin() * 0.3);
        }
        let conga = text(deep.join("conga.wav"));
        open(&mut rig, "tom", &text(deep.join("tom.wav")));
        rig.click(&format!("browser.file.{conga}"));
        assert_eq!(state(&rig).info.map(|(of, _)| of), Some(conga));
        // A favourite below the tree's depth limit stays visible with directions to reach it.
        let ninth = deep.join("Level 9");
        std::fs::create_dir_all(&ninth).unwrap();
        let bell = text(ninth.join("bell.wav"));
        std::fs::write(&bell, b"").unwrap();
        rig.run("browser.favorite", json!({"path": bell, "on": true}));
        rig.click("browser.tab.favorites");
        let favorite = format!("browser.favorite.{bell}");
        rig.send("ui.click", json!({"id": favorite, "button": "secondary"}));
        rig.click(&format!("{favorite}.menu.openContainingFolder"));
        assert_eq!(rig.app().browser_tab, FAVOURITES);
        assert_eq!(state(&rig).selected, favorite);
        assert!(rig.has(&favorite));
        assert!(rig.app().status.contains("add a folder closer"), "{}", rig.app().status);
        rig.run("browser.addFolder", json!({"path": text(ninth)}));
        rig.send("ui.click", json!({"id": favorite, "button": "secondary"}));
        rig.click(&format!("{favorite}.menu.openContainingFolder"));
        assert_eq!(state(&rig).selected, format!("browser.file.{bell}"));
        assert!(rig.has(&format!("browser.file.{bell}")));
        // In a folder longer than a listing shows, past its end.
        let big = root.join("Big");
        std::fs::create_dir_all(&big).unwrap();
        for n in 0..2000 {
            std::fs::write(big.join(format!("a{n:04}.wav")), b"").unwrap();
        }
        for name in ["zclap.wav", "zrim.wav", "zsnare.wav"] {
            crate::tests_journeys::write_wav(&big.join(name), 4_800, |i| (i as f32 * 0.05).sin() * 0.3);
        }
        // A scrollable search with the target near the top and its file row near the end of the folder.
        let extra = big.join("More");
        std::fs::create_dir(&extra).unwrap();
        for n in 0..64 {
            std::fs::write(extra.join(format!("zrim{n:02}.wav")), b"").unwrap();
        }
        let rim = text(big.join("zrim.wav"));
        open(&mut rig, "zrim", &rim);
        rig.frames(90);
        assert!(rig.has(&format!("browser.file.{rim}")), "the selected row stays in view after scrolling settles");
        for name in ["zclap.wav", "zsnare.wav"] {
            let neighbour = text(big.join(name));
            rig.click(&format!("browser.file.{neighbour}"));
            assert_eq!(state(&rig).info.map(|(of, _)| of), Some(neighbour));
        }
        assert_eq!(before, (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len()));
        let _ = std::fs::remove_dir_all(dir);
    }
}
