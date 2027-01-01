//! What the browser's rows, keys and menus do: a row's right-click menu by its kind, what a click,
//! a key or a menu item does to a row, the requests other parts of the app leave for the browser,
//! and the options key's menu.

use std::path::Path;

use craft::host::target::Caps;
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _, Trigger};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::runtime::env::Env;
use egui::{Response, Ui};
use loopcraft_engine::{Session, library};
use serde_json::json;

use super::TABS;
use super::model::{Act, Entry, Kind, MAX_DEPTH, Node, Tab, file_name};
use crate::dialogs::Then;
use crate::widgets::menu_id;
use crate::{FileDialog, LoopcraftApp};

/// The menu items that star a row and take its star off.
const STAR: &str = "Add to favourites";
const UNSTAR: &str = "Remove from favourites";
/// The menu item that shows a file in the system's file manager.
const REVEAL: &str = "Show in file manager";
/// A file's menu item away from the folder tree that opens the folder with the file selected.
const BROWSE: &str = "Open containing folder";
/// A folder's menu item that opens the batch dialog of the audio editor on it.
const PROCESS: &str = "Process…";
/// The most rows Back remembers.
pub(super) const MAX_BACK: usize = 64;
/// Every section of the tree, by its key in `Browser::closed`: Collapse all closes them all.
const SECTIONS: [&str; 11] = ["project", "patterns", "automation", "history", "channels", "plugins", "generators", "effects", "presets", "files", "favorites"];

/// Whether the platform has folders to show files in and to write files into: the web build has
/// none, so its menus leave out Show in file manager and Process….
pub(super) fn file_system(ui: &Ui) -> bool {
    Env::of(ui).view().shell().caps.contains(Caps::FILE_SYSTEM)
}

/// What a row's menu or the options menu asked for.
pub(super) enum Choice {
    /// Something done to the row: an item of its menu, by label.
    Act(Act),
    /// A tag of the user's ticked or unticked on the row.
    Tag(String),
    /// The prompt for a new tag on the row.
    NewTag,
    /// The options menu's tab, shown from then on.
    Tab(Tab),
    /// An item of the options menu, by its id (`collapseAll`, `back`, `addFolder`, `clearTags`).
    Item(&'static str),
}

/// The items of `node`'s menu by its kind: a row that can be starred has Add to (or Remove from)
/// favourites, after what the row itself does.
fn items(node: &Node, favorite: bool, file_system: bool) -> Vec<&'static str> {
    let star: &[&str] = match node.star() {
        Some(_) if favorite => &[UNSTAR],
        Some(_) => &[STAR],
        None => &[],
    };
    let reveal: &[&str] = if file_system { &[REVEAL] } else { &[] };
    match &node.kind {
        Kind::File(_, kind) => {
            let own: &[&str] = match kind.as_str() {
                "audio" => &["Preview", "Load into selected channel", "Add as new channel"],
                "midi" => &["Preview", "Import"],
                "soundfont" => &["Add as new channel"],
                _ => &["Open"],
            };
            let browse: &[&str] = if node.id.starts_with("browser.file.") { &[] } else { &[BROWSE] };
            [own, star, browse, reveal].concat()
        }
        Kind::Dir { root, .. } => {
            let process: &[&str] = if file_system { &[PROCESS] } else { &[] };
            [&["Rescan"][..], process, if *root { &["Remove folder"] } else { &[] }].concat()
        }
        Kind::Run { menu, .. } if node.taggable() => std::iter::once(*menu).filter(|menu| !menu.is_empty()).chain(star.iter().copied()).collect(),
        _ => Vec::new(),
    }
}

/// The right-click menu of `node`, hung from the list's response `list` while the list reports the
/// row's request: what was chosen that is done to the row. Items are keyed
/// `<row id>.menu.<menu_id(label)>`; every row that is a thing has Tags, a submenu that ticks the
/// user's tags on it (`<row id>.menu.tags.<tag>`) and makes new ones (`<row id>.menu.tags.new`,
/// through the app's prompt). A tag ticked here runs `browser.tag` at once.
pub(super) fn menu(app: &mut LoopcraftApp, ui: &mut Ui, list: &Response, node: &Node, favorite: bool) -> Option<Act> {
    let items = items(node, favorite, file_system(ui));
    let taggable = node.taggable();
    if items.is_empty() && !taggable {
        return None;
    }
    let tags = library::tags();
    let mut all: Vec<String> = tags.values().flatten().cloned().collect();
    all.sort();
    all.dedup();
    let mine: Vec<String> = tags.get(node.key()).cloned().unwrap_or_default();
    let keyed = format!("{}.menu", node.id);
    let shown = Menu::context(node.text.clone(), list).show(ui, |ui, _| {
        let mut picked = None;
        for &item in &items {
            if MenuItem::new(item).automation_key(format!("{keyed}.{}", menu_id(item))).show(ui).ran {
                picked = Some(Choice::Act(Act::Menu(item)));
            }
        }
        if taggable {
            let sub = format!("{keyed}.tags");
            let _ = Menu::submenu_row_keyed(ui, "Tags", sub.clone(), true, None, |ui, _| {
                for tag in &all {
                    let row = MenuItem::new(tag.clone()).check(mine.contains(tag)).automation_key(format!("{sub}.{}", menu_id(tag)));
                    if row.show(ui).ran {
                        picked = Some(Choice::Tag(tag.clone()));
                    }
                }
                if MenuItem::new("New tag…").automation_key(format!("{sub}.new")).show(ui).ran {
                    picked = Some(Choice::NewTag);
                }
            });
        }
        picked
    });
    let key = node.key().to_string();
    match shown.inner.flatten() {
        Some(Choice::Act(act)) => Some(act),
        Some(Choice::Tag(tag)) => {
            app.exec("browser.tag", json!({"key": key, "tag": tag}));
            None
        }
        Some(Choice::NewTag) => {
            app.ask("New tag", "", "browser.tag", json!({"key": key, "on": true}));
            None
        }
        _ => None,
    }
}

/// Reads a folder into the tree and reports whether its listing was truncated. An unreadable folder closes,
/// but not for an agent that may not read what the user has open.
fn list(app: &mut LoopcraftApp, path: &str) -> bool {
    let Some(listed) = app.exec("browser.list", json!({"path": path})) else {
        if app.session.grants().is_none() {
            app.browser.listing.remove(path);
        }
        return false;
    };
    app.browser.listing.set(path.to_string(), &listed);
    listed["truncated"] == true
}

/// Refresh the matching open folders, closing any that vanished, and repeat the current search.
fn reread(app: &mut LoopcraftApp, within: impl Fn(&str) -> bool) {
    let open: Vec<String> = app.browser.listing.paths().filter(|dir| within(dir)).map(str::to_owned).collect();
    for dir in open {
        list(app, &dir);
    }
    app.browser.found = None;
}

/// Extend a truncated listing with the playable or loadable files immediately around the target.
/// Keep only the closest file on each side while scanning, regardless of the folder's size.
fn neighbours(session: &Session, listed: &mut Vec<Entry>, target: &Path) {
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
        if !order.1.starts_with('.') && kind != "other" && session.finds_file(&path) {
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
fn browse(app: &mut LoopcraftApp, path: &str) {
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
        let Some(listed) = app.browser.listing.edit().get_mut(&at) else { break None };
        let full = match listed.iter().find(|(_, full, _)| Path::new(full) == next) {
            Some((_, full, _)) => full.clone(),
            // Past the end of a long folder's listing: the step is added in its place among the rest.
            None if app.session.finds_folder(&next) || app.session.finds_file(&next) => {
                let folder = app.session.finds_folder(&next);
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
            if !app.session.finds_file(&next) {
                break None;
            }
            if truncated && listed.last().is_some_and(|(name, _, _)| name.to_lowercase() == file_name(&full).to_lowercase()) {
                neighbours(&app.session, listed, &next);
            }
            break Some(full);
        }
        dir = Some(full);
    };
    let Some(row) = row else {
        // What the search found is read again first: reading it clears the status line.
        let query = app.browser.query.trim().to_lowercase();
        app.browser.found = (!query.is_empty()).then(|| super::find(app, query, library::folders()));
        app.status = format!("{BROWSE}: {} is no longer in your folders", file_name(path));
        return;
    };
    app.browser.query.clear();
    app.browser.filter.clear();
    app.browser.closed.retain(|key| *key != "files");
    if app.browser.tab != Tab::All {
        app.browser.tab = Tab::Files;
    }
    app.browser.cursor = Some(format!("browser.file.{row}"));
    app.browser.reveal = true;
}

/// Auditions an audio or MIDI file and keeps its summary for the row's tooltip.
pub(super) fn preview(app: &mut LoopcraftApp, path: &str) {
    app.browser.info = app.exec("browser.preview", json!({"path": path})).map(|info| {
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

/// What `act` does to the file at `path` of kind `kind`: open it into the project, load it into
/// the selected channel, show it in the file manager, open its containing folder or audition it.
pub(super) fn file(app: &mut LoopcraftApp, ui: &Ui, path: &str, kind: &str, act: Act) {
    match act {
        Act::Open | Act::Menu("Add as new channel" | "Import" | "Open") => {
            app.exec("browser.stopPreview", json!({}));
            crate::payload::open_file(app, path, kind);
        }
        Act::Menu("Load into selected channel") => {
            app.exec("channel.sample", json!({"path": path}));
        }
        Act::Menu(REVEAL) => crate::jobs::reveal(app, ui, Path::new(path)),
        Act::Menu(BROWSE) => browse(app, path),
        Act::Arrive | Act::Click | Act::Menu(_) if kind == "audio" || kind == "midi" => preview(app, path),
        _ => {}
    }
}

/// Does to a row what a click, a key or its menu asked for.
pub(super) fn apply(app: &mut LoopcraftApp, ui: &Ui, node: &Node, act: Act) {
    // Whether a folder that is `open` should be after `act`.
    let wanted = |open: bool| match act {
        Act::Expand => true,
        Act::Collapse => false,
        _ => !open,
    };
    let under = |dir: &str, path: &str| Path::new(dir).starts_with(path);
    if let (Act::Menu(STAR | UNSTAR), Some(star)) = (act, node.star()) {
        let (command, params) = star.toggle();
        app.exec(command, params);
        return;
    }
    match (&node.kind, act) {
        (Kind::File(path, kind), _) => file(app, ui, path, kind, act),
        // A click only selects a preset: loading one over a plugin's settings is a drop, Enter or the menu.
        (Kind::Run { command: "preset.apply", .. }, Act::Click) => {}
        (Kind::Run { command, params, .. }, Act::Click | Act::Open | Act::Menu(_)) => {
            app.exec(command, params.clone());
        }
        (Kind::Dir { path, .. }, Act::Menu(PROCESS)) => crate::audioedit::process(app, path),
        (Kind::Dir { path, .. }, Act::Menu("Remove folder")) => {
            app.exec("browser.removeFolder", json!({"path": path}));
            app.browser.listing.retain(|dir| !under(dir, path));
        }
        (Kind::Dir { path, .. }, Act::Menu(_)) => reread(app, |dir| under(dir, path)),
        (Kind::Dir { path, .. }, Act::Click | Act::Open | Act::Expand | Act::Collapse) => {
            let open = app.browser.listing.contains(path);
            if wanted(open) != open {
                if open {
                    app.browser.listing.remove(path);
                } else {
                    list(app, path);
                }
            }
        }
        (Kind::Folder(key), Act::Click | Act::Open | Act::Expand | Act::Collapse) => {
            let open = !app.browser.closed.contains(key);
            if wanted(open) != open {
                if open {
                    app.browser.closed.push(*key);
                } else {
                    app.browser.closed.retain(|k| k != key);
                }
            }
        }
        (Kind::AddFolder, Act::Click | Act::Open) => add_folder(app),
        _ => {}
    }
}

/// Asks the host for a folder to add; the answer runs `browser.addFolder` with its path a pass
/// later.
fn add_folder(app: &mut LoopcraftApp) {
    app.pick(FileDialog::ExportFolder, Then::Run("browser.addFolder", json!({}), None));
}

/// What the requests other parts of the app left for the browser ask of this pass.
#[derive(Default)]
pub(super) struct Asked {
    /// Tools ▸ Browser find: the search field takes the caret.
    pub focus: bool,
    /// The row to bring into view.
    pub reveal: Option<String>,
}

/// Takes what Tools ▸ Browser find (`view.tools.find`), View ▸ Plugin database and Add ▸ Browse
/// presets (`view.tools.place`) and Patterns ▸ Open in project browser (`view.composer.browse`)
/// asked of the browser, and shows it. Each request is taken, so it acts in the pass that takes it
/// and never again: a second pass of the frame finds nothing left and changes nothing.
pub(super) fn search_requests(app: &mut LoopcraftApp) -> Asked {
    let mut asked = Asked::default();
    // Tools ▸ Browser find puts the caret in the search field, over everything, with what it was
    // asked to look for.
    if let Some((query, asked_by)) = app.session.take_find() {
        app.browser.tab = Tab::All;
        if !query.is_empty() {
            (*app.browser.query, app.browser.asked_by) = (query, asked_by);
        }
        asked.focus = true;
    }
    // View ▸ Plugin database and Add ▸ Browse presets open the plugins tab on what they name.
    if let Some(place) = app.session.view.tools.place.take() {
        app.browser.tab = Tab::Plugins;
        app.browser.query.clear();
        let (open, closed): (&[&'static str], &[&'static str]) = match place {
            library::Place::Plugins => (&["plugins", "generators", "effects"], &[]),
            library::Place::Presets => (&["plugins", "presets"], &["generators", "effects"]),
        };
        app.browser.closed.retain(|key| !open.contains(key) && !closed.contains(key));
        app.browser.closed.extend(closed);
    }
    // Patterns ▸ Open in project browser: the project tab, with the pattern's row the cursor row.
    if let Some(pattern) = app.session.view.composer.browse.take() {
        app.browser.tab = Tab::Project;
        app.browser.query.clear();
        app.browser.closed.retain(|key| !["project", "patterns"].contains(key));
        let row = format!("browser.pattern{pattern}");
        app.browser.cursor = Some(row.clone());
        asked.reveal = Some(row);
    }
    asked
}

/// The options key's menu (`browser.options.menu.<item>`), hung from the key `opener`: which tab
/// shows (`tab` is the one that does), Collapse all, Back (while `back` has a row), Add a folder,
/// Reread all folders and Clear the tags chosen (while `tagged`). What was chosen.
pub(super) fn options(ui: &mut Ui, opener: &Response, tab: Tab, back: bool, tagged: bool) -> Option<Choice> {
    let keyed = "browser.options.menu";
    let shown = Menu::new("Browser options").opened_by(opener, Trigger::Click).show(ui, |ui, _| {
        let mut picked = None;
        let _ = MenuItem::heading("Show").show(ui);
        for (shows, id, name, ..) in TABS {
            if MenuItem::new(name).radio_mark(tab == shows).automation_key(format!("{keyed}.{id}")).show(ui).ran {
                picked = Some(Choice::Tab(shows));
            }
        }
        for (item, label, enabled) in [
            ("collapseAll", "Collapse all", true),
            ("back", "Back", back),
            ("addFolder", "Add a folder…", true),
            ("reread", "Reread all folders", true),
            ("clearTags", "Clear the tags chosen", tagged),
        ] {
            if MenuItem::new(label).enabled(enabled).automation_key(format!("{keyed}.{item}")).show(ui).ran {
                picked = Some(Choice::Item(item));
            }
        }
        picked
    });
    shown.inner.flatten()
}

/// Does what the options menu or a header key chose. Returns the row Back went to, to bring into
/// view.
pub(super) fn choose(app: &mut LoopcraftApp, choice: Choice) -> Option<String> {
    match choice {
        Choice::Tab(tab) => app.browser.tab = tab,
        Choice::Item("collapseAll") => {
            app.browser.closed = SECTIONS.to_vec();
            app.browser.listing.edit().clear();
        }
        Choice::Item("back") => {
            let before = app.browser.back.pop()?;
            app.browser.cursor = Some(before.clone());
            return Some(before);
        }
        Choice::Item("addFolder") => add_folder(app),
        Choice::Item("reread") => reread(app, |_| true),
        Choice::Item("clearTags") => app.browser.filter.clear(),
        _ => {}
    }
    None
}
