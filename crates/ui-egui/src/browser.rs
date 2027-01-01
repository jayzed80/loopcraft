//! The browser: tabs and a search field over a tree of the current project, the plugin database
//! and the user's folders. Clicking a folder opens or closes it, an instrument adds a channel, an
//! effect goes onto the selected mixer track, an audio or MIDI file is auditioned (and loaded on a
//! double-click). With the tree or the search field holding the keys, the arrow keys walk the rows
//! and Enter loads. A preset is only selected by a click or a double click. Audio files,
//! SoundFonts, plugins, presets and patterns can be dragged out, onto the
//! channel rack, the playlist or a mixer track: [`crate::DragPayload`]'s methods say what a drop does
//! where.
//!
//! Its title bar has the options menu, Collapse all and Back (to the row selected before). Any
//! file, instrument, effect or preset can be starred (from its menu, or the star at its right
//! end under the pointer) to keep it in the Favourites tab, and tagged from its menu; the TAGS
//! key in the footer narrows the tree to what carries the tags chosen. A file selected shows its
//! title, date, size and path over the footer.

use std::borrow::Cow;
use std::path::Path;
use std::sync::Arc;

use craft::behavior::{ColumnWidth, DisplayOrder, ItemSource, Proposal, Selection, SelectionChange};
use craft::i18n::{TimePrecision, utc_stamp};
use craft::theme::Size;
use craft::theme::variant::Tone;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::contract::{
    Bind, CollectionEvent, Gap, LeadSource, ListDrag, MemoProps, MemoView, Outbox, Pad, PadEdges, PopupKind, Props as _, Revision, SelectMode, Show as _,
    ShowCollection as _, ShowContainer as _, SizeLimits, Sizing, ThemeScope, Tracked, Trigger, bind_tracked,
};
use craft::ui::display::{Elide, Text};
use craft::ui::docking::PanelSpec;
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::{Grid, Row, Stack};
use craft::ui::list::{List, ListRow, RowEvent, RowInk, TrailingFace, TrailingPart, TreeIndent};
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::{Env, with_env};
use craft::ui::runtime::focus::FocusRequest;
use craft::ui::style::{SurfaceKind, TypeRole};
use craft::ui::tabs::{Tab as TabFace, TabKind, TabStrip};
use craft::ui::text::TextField;
use craft_mcp::roots::Roots;
use egui::{Ui, vec2};
use loopcraft_engine::{Session, library};
use serde_json::json;

mod actions;
pub(crate) mod model;

use actions::Choice;
pub(crate) use model::Tab;
use model::{Act, Kind, Node, Section, Star, Tree};

use crate::LoopcraftApp;
use crate::glyphs::Icon;
use crate::widgets::menu_id;

/// The browser's state on one carrier: the tab, the closed sections, the cursor row, the selected
/// file's facts, the open folders' entries, the search and its reply, the last audition's note,
/// the Back history and the tag filter. Unchanged rows and their lookup index are shared across passes.
#[derive(Default)]
pub(crate) struct Browser {
    tree: Option<Arc<Tree>>,
    /// Advances whenever the rows or their visible metadata are rebuilt.
    tree_revision: u64,
    /// The tab shown.
    pub tab: Tab,
    /// The sections closed, by their keys (`patterns`, `files`, …).
    pub closed: Vec<&'static str>,
    /// The id of the row the keyboard is on (`browser.channel0`).
    pub cursor: Option<String>,
    /// Centre the file and give the tree focus on the pass after opening its containing folder.
    reveal: bool,
    /// What the panel over the footer says about the file the cursor is on; set when the cursor
    /// moves, never per pass.
    pub about: Option<About>,
    /// The open folders on disk and what was listed in each.
    pub listing: model::Listing,
    /// What the search field holds. Tracked, so the tree built from it reruns the pass when the field edits it.
    pub query: Tracked<String>,
    /// The agent that asked for it, whose folders the search stays in; none for the user.
    pub asked_by: Option<Roots>,
    /// The files the search found, for the query and the folders it was made over.
    pub found: Option<model::Found>,
    /// The file auditioned last and what its decode said about it: that row's tooltip.
    pub info: Option<(String, String)>,
    /// The rows the cursor was on before, the last last (Back).
    pub back: Vec<String>,
    /// The tags the tree is narrowed to: it shows what carries any of them.
    pub filter: Tracked<Vec<String>>,
}

/// What the panel over the footer says about the selected file.
pub(crate) struct About {
    /// Where the file is.
    pub path: String,
    /// When it was last changed, in UTC to the minute.
    pub date: String,
    /// How big it is, in the user's units.
    pub size: String,
}

/// The key of the divider between the browser and the workspace.
pub(crate) const DIVIDER_KEY: &str = "dock.browser";

/// The least width the browser's column narrows to.
pub(super) const LEAST_WIDTH: f32 = 204.0;

/// The tabs in the order the tab row shows them: the tab, the name in its key, what assistive
/// technology calls it, its glyph and its tooltip.
const TABS: [(Tab, &str, &str, Icon, &str); 5] = [
    (Tab::All, "all", "All", Icon::Wave, "All: the project, the plugins and your folders"),
    (Tab::Project, "project", "Project", Icon::File, "Current project: its patterns, history and channels"),
    (Tab::Plugins, "plugins", "Plugins", Icon::Speaker, "Plugin database: the instruments and effects, and their presets"),
    (Tab::Files, "files", "Files", Icon::Folder, "Files: the folders you have added"),
    (Tab::Favorites, "favorites", "Favourites", Icon::Star, "Favourites: every file, instrument, effect and preset you starred"),
];

/// The star at a row's end that keeps it in the Favourites tab.
const STAR: TrailingPart = TrailingPart::new(0);

/// The browser's column can grow to half the workspace. A floating browser has no maximum.
pub(crate) fn spec(least: f32, limit: Option<f32>) -> PanelSpec {
    let min = vec2(least, 0.0);
    let limits = match limit {
        Some(width) => SizeLimits::new(min, vec2(width.clamp(least, SizeLimits::BOUND), SizeLimits::BOUND)),
        None => SizeLimits::at_least(min),
    };
    PanelSpec::new("Browser").limits(limits)
}

/// The tone of a section's labels and glyphs: the closest semantic tone to the colour production gave it.
fn tone(section: Section) -> Tone {
    match section {
        Section::Project | Section::Favorites => Tone::Accent,
        Section::Patterns | Section::History => Tone::Warn,
        Section::Channels => Tone::Info,
        Section::Plugins => Tone::Bad,
        // Production's automation tint is a yellow green: the green tone is the closest.
        Section::Effects | Section::Automation => Tone::Good,
        Section::Files | Section::Dim => Tone::Neutral,
    }
}

/// The row of `node`, keyed by its id. Its tooltip is where a file is, or what the file auditioned
/// last (`info`) holds; a row that can be starred has the star at its end, shown under the pointer
/// or while it is starred (`<row>.star`).
fn row<'r>(node: &Node, favorite: bool, info: Option<&(String, String)>) -> ListRow<'r> {
    let hint = match (&node.kind, info) {
        (Kind::File(path, _), Some((of, said))) if of == path => said.clone(),
        _ => node.hint().to_string(),
    };
    // `List::current` marks one key, and the tree has several current rows (the pattern, the channel, the history step), so each takes the row's highlight look.
    // A row stands at its depth in the tree, a folder as a group of the rows under it.
    let mut row = ListRow::new(node.text.clone())
        .depth(node.depth)
        .tone(tone(node.section))
        .ink(RowInk::Tone)
        .highlight(node.current)
        .tooltip(hint)
        .automation_key(node.id.clone());
    if let Some(open) = node.open {
        row = row.group(open);
    }
    if let Some(icon) = node.icon {
        row = row.icon(IconSpec::svg(icon.id()));
    }
    if node.section == Section::Dim {
        row = row.ink(RowInk::Muted);
    }
    if node.star().is_some() {
        let face = TrailingFace::toggle(IconSpec::svg(Icon::Star.id()), favorite);
        row = if favorite {
            row.trailing_part(STAR, face, "Take it out of the favourites").trailing_key(format!("{}.star", node.id))
        } else {
            row.trailing_part_revealed(STAR, face, "Star it: keep it in the Favourites tab").trailing_key(format!("{}.star", node.id))
        };
    }
    row
}

/// The tabs, keyed by their place in [`TABS`].
struct Tabs;

impl DisplayOrder<usize> for Tabs {
    fn len(&self) -> usize {
        TABS.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < TABS.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        TABS.get(at).map(|(_, _, name, ..)| Cow::Borrowed(*name))
    }
}

impl ItemSource<usize> for Tabs {}

/// Tools before the dock's Browser tab. Return the row Back went to so the tree can reveal it.
pub(crate) fn header(app: &mut LoopcraftApp, ui: &mut Ui) -> Option<String> {
    let (tab, back, tagged) = (app.browser.tab, !app.browser.back.is_empty(), !app.browser.filter.is_empty());
    let mut chosen = None;
    let _ = Row::new().show(ui, |ui, _| {
        let opener = IconButton::new(Icon::Down.id())
            .label("Browser options")
            .tooltip("Browser options: which tab shows, collapse all, back, add a folder, reread all folders")
            .automation_key("browser.options")
            .show(ui);
        if let Some(choice) = actions::options(ui, &opener.response, tab, back, tagged) {
            chosen = Some(choice);
        }
        let collapse = IconButton::new(Icon::Up.id()).label("Collapse all").tooltip("Collapse all: close every open folder").automation_key("browser.collapse");
        if collapse.show(ui).clicked() {
            chosen = Some(Choice::Item("collapseAll"));
        }
        let before = IconButton::new(Icon::Left.id()).label("Back").tooltip("Back: to the row selected before").enabled(back).automation_key("browser.back");
        if before.show(ui).clicked() {
            chosen = Some(Choice::Item("back"));
        }
    });
    chosen.and_then(|choice| actions::choose(app, choice))
}

/// The place of the tab on show in [`TABS`].
fn shown_tab(app: &LoopcraftApp) -> usize {
    TABS.iter().position(|(tab, ..)| *tab == app.browser.tab).unwrap_or(0)
}

/// The row of tabs, each a glyph: a click shows its tab.
fn tabs(app: &mut LoopcraftApp, ui: &mut Ui) {
    let shown = shown_tab(app);
    let out = TabStrip::new("Browser tabs")
        .kind(TabKind::Icon)
        .shown(shown)
        .tooltip("The browser's views: click one to show it")
        .automation_key("browser.tabs")
        .show_items(ui, &Tabs, &mut |key, _| {
            let Some(&(_, id, name, icon, hint)) = TABS.get(*key) else { return TabFace::new("") };
            TabFace::new(name).icon(icon.id()).tooltip(hint).automation_key(format!("browser.tab.{id}"))
        });
    // A click (or Space or Enter on the lead) selects a tab; the overflow menu picks one.
    let selected = out.response.events.iter().rev().find_map(|event| match event {
        CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } => keys.last().copied(),
        CollectionEvent::Selection { change: SelectionChange::Toggle(key), .. } => Some(*key),
        _ => None,
    });
    if let Some((tab, ..)) = out.picked.or(selected).and_then(|at| TABS.get(at)) {
        app.browser.tab = *tab;
    }
}

/// The folders the search is held to: those of the agent that acts, else of the one that asked for it.
fn search_grants(app: &LoopcraftApp) -> Option<&Roots> {
    app.session.grants().or(app.browser.asked_by.as_ref())
}

/// The files a search for `query` (trimmed and lower case) finds in the folders `roots`.
fn find(app: &mut LoopcraftApp, query: String, roots: Vec<String>) -> model::Found {
    // Opening the folder of a vanished result refreshes the same query over the same roots.
    app.browser.tree = None;
    let (grants, in_force) = (search_grants(app).cloned(), app.session.grants().cloned());
    app.session.hold_to(grants.clone());
    let reply = app.exec("browser.search", json!({"query": query, "limit": model::MAX_FOUND})).unwrap_or_default();
    app.session.hold_to(in_force);
    model::Found::new(query, roots, grants, &reply)
}

/// The tree of this pass. The search's files are brought up to date first: the folders are walked
/// again after a rescan or when the query or folders differ from the ones `found` was made for, so an
/// agent's `browser.addFolder` (which changes the folders without a click here) is searched too.
fn build(app: &mut LoopcraftApp) -> Arc<Tree> {
    let query = app.browser.query.trim().to_lowercase();
    let roots = library::folders();
    if !query.is_empty()
        && matches!(app.browser.tab, Tab::All | Tab::Files)
        && !app.browser.found.as_ref().is_some_and(|found| found.is_for(&query, &roots, search_grants(app)))
    {
        app.browser.found = Some(find(app, query.clone(), roots.clone()));
    }
    model::build(app, query, roots)
}

/// What the search field reported in this pass.
#[derive(Default)]
struct Typed {
    /// Up (`Some(true)`) or Down (`Some(false)`) in the field.
    up_down: Option<bool>,
    /// Enter in the field.
    submitted: bool,
    /// Escape in the field.
    escaped: bool,
}

/// The footer: the TAGS key and its menu, the search field, Reveal (on platforms with a
/// file manager) and Find. `focus` gives the search field the caret, in the pass Tools ▸
/// Browser find asked for it. Escape clears the search; a tag picked narrows the tree to it.
fn footer(app: &mut LoopcraftApp, ui: &mut Ui, tree: &Tree, focus: bool) -> Typed {
    let mut tags: Vec<String> = library::tags().into_values().flatten().collect();
    tags.sort();
    tags.dedup();
    // A tag that is gone narrows nothing.
    if app.browser.filter.iter().any(|tag| !tags.contains(tag)) {
        app.browser.filter.retain(|tag| tags.contains(tag));
    }
    let place = app.browser.cursor.as_deref().and_then(|key| tree.get(key)).and_then(|node| match &node.kind {
        Kind::File(path, _) | Kind::Dir { path, .. } => Some(path.clone()),
        _ => None,
    });
    let query = app.browser.query.revision();
    let live_pass = if focus { Some(ui.ctx().cumulative_pass_nr()) } else { crate::widgets::live_pass(ui) };
    let mut typed = Vec::new();
    let inputs = FooterInputs { tags, filter: app.browser.filter.to_vec(), place, query, focus, live_pass, app, typed: Outbox::new(&mut typed) };
    MemoView::new("browser.footer", inputs, footer_controls).shown_out_of_view().show(ui);
    // Whoever edits the search asks for it.
    if app.browser.query.revision() != query {
        app.browser.asked_by = app.session.grants().cloned();
    }
    typed.pop().unwrap_or_default()
}

/// What the footer shows. Input reaches it only in a pass that runs it, so `typed` is empty after a replay.
#[derive(MemoProps)]
struct FooterInputs<'a> {
    /// Every tag in use, and the ones that narrow the tree.
    tags: Vec<String>,
    filter: Vec<String>,
    /// The file or folder the cursor is on.
    place: Option<String>,
    query: Revision,
    focus: bool,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "query", reason = "the footer edits the query and the filter, both keyed, and reads nothing else of the app")]
    app: &'a mut LoopcraftApp,
    typed: Outbox<'a, Typed>,
}

fn footer_controls(inputs: &mut FooterInputs<'_>, ui: &mut Ui) {
    let FooterInputs { tags: all, filter, place, focus, app, .. } = inputs;
    let file_system = actions::file_system(ui);
    // A tag to tick or untick, or `None` to clear them all.
    let mut picked: Option<Option<String>> = None;
    let mut typed = Typed::default();
    let mut reveal = false;
    // A row measured in isolation asks for the whole search field. Offer its actual remaining
    // width, keeping a few characters and both actions. A narrow browser stacks the rows instead.
    let tags = || {
        Button::new("TAGS")
            .popup(PopupKind::Menu)
            .selected(!filter.is_empty())
            .tooltip("Tags: show only what carries the tags you choose (tag a row from its menu)")
            .automation_key("browser.tags")
    };
    let controls = Env::of(ui).tokens.size.control.md;
    let tag_width = tags().measure_in(ui, Proposal::Ideal).x;
    let remaining = ui.available_width() - tag_width - Gap::Item.points(ui);
    let search_min = controls * 5.0 + Gap::Tight.points(ui) * 2.0;
    let search = if remaining.is_finite() { ColumnWidth::Fixed(remaining.max(search_min)) } else { ColumnWidth::fill(1.0) };
    let _ = Grid::of_columns(vec![ColumnWidth::Fixed(tag_width), search]).gap(Gap::Item).sizing(Sizing::FillWidth).show(ui, |ui, _| {
        let opener = tags().show(ui);
        let shown = Menu::new("Tags").opened_by(&opener.response, Trigger::Click).show(ui, |ui, _| {
            let mut chosen = None;
            let _ = MenuItem::heading(if all.is_empty() { "No tags yet: tag a row from its menu" } else { "Show what carries" }).show(ui);
            for tag in all.iter() {
                let item = MenuItem::new(tag.clone()).check(filter.contains(tag)).automation_key(format!("browser.tags.menu.{}", menu_id(tag)));
                if item.show(ui).ran {
                    chosen = Some(Some(tag.clone()));
                }
            }
            if MenuItem::new("Clear").enabled(!filter.is_empty()).automation_key("browser.tags.menu.clear").show(ui).ran {
                chosen = Some(None);
            }
            chosen
        });
        if let Some(chosen) = shown.inner.flatten() {
            picked = Some(chosen);
        }
        let _ = Row::new().gap(Gap::Tight).sizing(Sizing::FillWidth).show(ui, |ui, _| {
            // Use the search field's clear button. Escape also leaves the field so the typing
            // keyboard works again. The host clears the committed query below.
            let mut field = TextField::search("Search", bind_tracked!(app.browser.query))
                .compact()
                .role(TypeRole::Body)
                .keeps_on_escape()
                .look(craft::ui::text::FieldLook::Quiet)
                .placeholder("Search…")
                .up_down_reports()
                .submits()
                .sizing(Sizing::Fill)
                .tooltip("Search the project, the plugins and your folders")
                .automation_key("browser.search");
            if *focus {
                field = field.request_focus(FocusRequest::Take);
            }
            let edit = field.show(ui);
            typed = Typed { up_down: edit.up_down, submitted: edit.submitted, escaped: edit.escaped };
            if file_system {
                let key = IconButton::new(Icon::Folder.id())
                    .label("Show the selected file or folder in the file manager")
                    .tooltip("Show the selected file or folder in the file manager")
                    .enabled(place.is_some())
                    .automation_key("browser.reveal");
                reveal |= key.show(ui).clicked();
            }
            // The Find key is Tools ▸ Browser find: its tooltip shows the command's shortcut.
            let _ = IconButton::command(Icon::Search.id(), "tools.browserFind").label("Search").automation_key("browser.find").show(ui);
        });
    });
    if typed.escaped && !app.browser.query.is_empty() {
        app.browser.query.clear();
    }
    match picked {
        Some(Some(tag)) if app.browser.filter.contains(&tag) => app.browser.filter.retain(|chosen| *chosen != tag),
        Some(Some(tag)) => app.browser.filter.push(tag),
        Some(None) => app.browser.filter.clear(),
        None => {}
    }
    if reveal && let Some(path) = place {
        crate::jobs::reveal(app, ui, Path::new(path));
    }
    inputs.typed.send(typed);
}

/// The row an arrow key in the search field moves the cursor to: the one before it (`up`) or after
/// it in this pass's tree, clamped to the first and the last; the first row when the cursor is on
/// none shown.
fn step(tree: &Tree, cursor: Option<&str>, up: bool) -> Option<String> {
    let last = tree.len().checked_sub(1)?;
    let at = cursor.and_then(|key| tree.position(key));
    let to = match at {
        Some(at) if up => at.saturating_sub(1),
        Some(at) => (at + 1).min(last),
        None => 0,
    };
    Some(tree.key(to))
}

/// The panel over the footer about the file the cursor is on: its title, date, size and path.
fn details(app: &LoopcraftApp, ui: &mut Ui) {
    let Some(about) = &app.browser.about else { return };
    let title = Path::new(&about.path).file_stem().and_then(|stem| stem.to_str()).unwrap_or(&about.path).to_string();
    let lines = [("Title", title.as_str()), ("Date", about.date.as_str()), ("Size", about.size.as_str()), ("Path", about.path.as_str())];
    let _ = FieldGroup::new("Selected file").tooltip("The selected file: its title, date, size and where it is").automation_key("browser.about").show(
        ui,
        |ui, _| {
            for (label, value) in lines {
                let _ = Field::new(label).value(value).show(ui, |ui, _| {
                    // A long, unbroken path can force the value past the panel edge. Preserve the
                    // filename on screen and let the tooltip and screen reader give the full path.
                    let cut = if label == "Path" { Elide::Path } else { Elide::End };
                    Text::new(value.to_owned()).sizing(Sizing::FillWidth).elide(cut).show(ui);
                });
            }
        },
    );
}

/// What the panel over the footer says about the row `cursor` of `tree`: the file's facts, or
/// nothing for a row that is no file.
fn facts(ui: &Ui, session: &Session, tree: &Tree, cursor: Option<&str>) -> Option<About> {
    let node = tree.get(cursor?)?;
    let Kind::File(path, _) = &node.kind else { return None };
    let meta = session.may_show(path).then(|| std::fs::metadata(path).ok()).flatten().filter(std::fs::Metadata::is_file);
    let modified = meta.as_ref().and_then(|m| m.modified().ok()).and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok());
    Some(About {
        path: path.clone(),
        date: modified.map_or_else(
            || "?".into(),
            |since| {
                let stamp = utc_stamp(i64::try_from(since.as_secs()).unwrap_or(i64::MAX), TimePrecision::Minutes);
                format!("{stamp} UTC")
            },
        ),
        size: meta.map_or_else(|| "?".into(), |m| Env::of(ui).view().units().file_size(m.len())),
    })
}

/// Moving to a new file ends the old audition, even if the new one cannot be played.
fn stop_previous(app: &mut LoopcraftApp, node: &Node) {
    if matches!(node.kind, Kind::File(..)) {
        app.exec("browser.stopPreview", json!({}));
        app.browser.info = None;
    }
}

/// Moves the cursor to the row `key` of `tree` and does `act` to it. The row the cursor was on
/// before (`last`) goes on Back's list when it is another one.
fn act_on(app: &mut LoopcraftApp, ui: &Ui, tree: &Tree, last: &mut Option<String>, key: &str, act: Act) {
    let Some(node) = tree.get(key) else { return };
    if last.as_deref() != Some(key) {
        stop_previous(app, node);
    }
    if let Some(before) = last.take().filter(|before| before != key) {
        let back = &mut app.browser.back;
        back.push(before);
        let over = back.len().saturating_sub(actions::MAX_BACK);
        back.drain(..over);
    }
    *last = Some(key.to_string());
    app.browser.cursor = Some(key.to_string());
    actions::apply(app, ui, node, act);
}

/// Keep command polling, tabs, details and the search field live, but replay the
/// list when another panel needs a frame and the visible rows have not changed.
#[derive(MemoProps)]
struct TreeInputs<'a> {
    revision: u64,
    cursor: Option<String>,
    info: Option<(String, String)>,
    reveal: Option<String>,
    center: bool,
    live_pass: Option<u64>,
    #[memo_props(
        covered_by = "revision",
        reason = "the tree basis tracks project, selection, library and filter changes. Cursor and audition text are keyed separately"
    )]
    source: (&'a mut LoopcraftApp, &'a Arc<Tree>),
    actions: Outbox<'a, (String, Act)>,
}

fn visible_rows(app: &mut LoopcraftApp, ui: &mut Ui, tree: &Arc<Tree>, reveal: Option<String>, center: bool) -> Vec<(String, Act)> {
    // Successive requests may name the same row. The row menu can also be
    // reading a changing list of tags while the project stays still.
    let live = center || reveal.is_some() || crate::widgets::menu_or_modal_open(ui.ctx()) || ui.input(|input| input.pointer.any_released());
    let mut actions = Vec::new();
    let inputs = TreeInputs {
        revision: app.browser.tree_revision,
        cursor: app.browser.cursor.clone(),
        info: app.browser.info.clone(),
        reveal,
        center,
        live_pass: live.then(|| ui.ctx().cumulative_pass_nr()),
        source: (app, tree),
        actions: Outbox::new(&mut actions),
    };
    MemoView::new("browser.rows", inputs, |inputs, ui| {
        let (app, tree) = &mut inputs.source;
        for action in tree_list(app, ui, tree, inputs.reveal.take(), inputs.center) {
            inputs.actions.send(action);
        }
    })
    .shown_out_of_view()
    .show(ui);
    actions
}

/// The tree as one list: rows keyed by their ids, the cursor as the keyboard's lead, the rows that
/// drag carrying their payloads, and `reveal` brought into view. Returns what was done to which
/// rows, in order; a star clicked and a tag picked from a row's menu are done here.
fn tree_list(app: &mut LoopcraftApp, ui: &mut Ui, tree: &Arc<Tree>, reveal: Option<String>, center: bool) -> Vec<(String, Act)> {
    let project = Arc::clone(&app.session.project);
    let info = app.browser.info.clone();
    // The drag callback owns a handle to the same rows and builds only the grabbed payload.
    let carried = Arc::clone(tree);
    let selection = app.browser.cursor.clone().map_or_else(Selection::default, Selection::single);
    let mut list = List::<String>::new("Browser")
        .tree(true)
        .select(SelectMode::Single)
        .selection(Bind::given(selection))
        .keyboard_lead(Bind::bound(&mut app.browser.cursor))
        .drag_payload(move |drag: &ListDrag<String>| carried.get(&drag.grabbed)?.payload())
        .sizing(Sizing::Fill)
        .tooltip("Click a row to open it or use it, drag it onto a channel, the playlist or a mixer track; right-click it for more")
        .automation_key("browser.tree");
    if let Some(key) = reveal {
        list = list.reveal(key);
        if center {
            list = list.center_reveal(true).request_focus(FocusRequest::Take);
        }
    }
    let out = list.show_items(ui, tree.as_ref(), &mut |key, icx| {
        let Some(node) = tree.get(key) else { return ListRow::new("") };
        row(node, tree.is_favorite(&project, node), info.as_ref()).state(icx.row.clone())
    });

    let mut acts = Vec::new();
    // A click on a folder's disclosure reports the open change; the click it also is does not
    // toggle the folder back.
    let mut opened: Vec<&String> = Vec::new();
    for event in &out.events {
        match event {
            CollectionEvent::Open(change) => {
                opened.push(&change.key);
                acts.push((change.key.clone(), if change.open { Act::Expand } else { Act::Collapse }));
            }
            CollectionEvent::LeadMoved { key, by: LeadSource::Keys, .. } => acts.push((key.clone(), Act::Arrive)),
            CollectionEvent::Selection { change: SelectionChange::Set(keys), by: LeadSource::Pointer, .. } => {
                if let Some(key) = keys.last() {
                    acts.push((key.clone(), Act::Click));
                }
            }
            CollectionEvent::Selection { change: SelectionChange::Toggle(key), by: LeadSource::Pointer, .. } | CollectionEvent::Picked { key, .. } => {
                acts.push((key.clone(), Act::Click));
            }
            // A double click (a pointer activation) leaves a preset as a single click does; Enter loads it.
            CollectionEvent::Activate(key) => {
                let act = if out.activation_clicks > 0 && tree.get(key).is_some_and(Node::is_preset) { Act::Click } else { Act::Open };
                acts.push((key.clone(), act));
            }
            CollectionEvent::Item(key, RowEvent::Trailing { part, .. }) if *part == STAR => {
                if let Some((command, params)) = tree.get(key).and_then(Node::star).map(Star::toggle) {
                    app.exec(command, params);
                }
            }
            _ => {}
        }
    }
    acts.retain(|(key, act)| !(*act == Act::Click && opened.contains(&key)));
    if let Some(request) = &out.menu
        && let Some(node) = tree.get(&request.key)
        && let Some(act) = actions::menu(app, ui, &out.response, node, tree.is_favorite(&project, node))
    {
        acts.push((node.id.clone(), act));
    }
    acts
}

/// The browser panel's body, for the dock (`Panel::Browser`): the title bar and the tabs at the
/// top, the footer and the panel about the selected file at the bottom, the tree between them. The
/// dock draws the panel's surface and edge.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui, back: Option<&str>) {
    let asked = actions::search_requests(app);
    let _ = Stack::new().fill().gap(Gap::Tight).show(ui, |ui, _| {
        let center = !craft::ui::runtime::measure::active(ui.ctx()) && std::mem::take(&mut app.browser.reveal);
        let reveal = if center { app.browser.cursor.clone() } else { back.or(asked.reveal.as_deref()).map(str::to_owned) };
        // Keep the five view icons easy to hit without increasing the spacing of the file rows.
        Stack::new().fill_width().surface(SurfaceKind::Canvas).theme(ThemeScope::new().density(Size::Comfortable)).show(ui, |ui, _| {
            let shown = shown_tab(app);
            crate::widgets::kept(app, ui, "browser.tabs", shown, tabs);
        });

        // The cursor row as the pass began: a row acted on that is not it puts it on Back's list, and a
        // cursor that moved tells the panel over the footer about its file.
        let before = app.browser.cursor.clone();
        let mut last = before.clone();
        let tree = build(app);
        if let Some(node) = back.and_then(|key| tree.get(key)) {
            stop_previous(app, node);
        }
        // Indent a level by one body em so deep folders leave room for sample names.
        // The disclosure targets remain full size and the tree keeps its actual depth.
        let indent = Env::of(ui).tokens.typography.body.size.floor();
        let acts = with_env(
            ui,
            |overrides| {
                overrides.values.set(TreeIndent::new(indent));
            },
            // The inset keeps the scrollbar out of the reach of the divider beside the browser.
            |ui| {
                let inset = crate::widgets::built_apart(|| Stack::new().fill().pad(Pad::Control).pad_edges(PadEdges::Inline));
                inset.show(ui, |ui, _| visible_rows(app, ui, &tree, reveal.clone(), center)).inner.unwrap_or_default()
            },
        );
        details(app, ui);
        let typed = footer(app, ui, &tree, asked.focus);
        if let Some(up) = typed.up_down
            && let Some(key) = step(&tree, app.browser.cursor.as_deref(), up)
        {
            act_on(app, ui, &tree, &mut last, &key, Act::Arrive);
        }
        if typed.submitted
            && let Some(key) = app.browser.cursor.clone()
        {
            act_on(app, ui, &tree, &mut last, &key, Act::Open);
        }
        for (key, act) in acts {
            act_on(app, ui, &tree, &mut last, &key, act);
        }
        if center || back.is_some() || app.browser.cursor != before {
            app.browser.about = facts(ui, &app.session, &tree, app.browser.cursor.as_deref());
        }
    });
}

#[cfg(test)]
mod tests {
    use craft::ui::contract::Role;
    use egui::{Key, Pos2, pos2};
    use loopcraft_engine::{Session, presets};
    use loopcraft_project::{ClipSource, PluginKind};
    use serde_json::json;

    use super::model::Tab;

    use crate::DragPayload;
    use crate::rig::Rig;

    /// The key on screen of the browser row whose key ends in `tail`.
    fn row(rig: &Rig, tail: &str) -> String {
        let keys = rig.keys("browser.");
        keys.iter().find(|key| key.ends_with(tail)).cloned().unwrap_or_else(|| panic!("no row '…{tail}' in {keys:?}"))
    }

    /// The channels' names, in the rack's order.
    fn names(rig: &Rig) -> Vec<String> {
        rig.app().session.project.channels.iter().map(|c| c.name.clone()).collect()
    }

    /// The middle of the control `key`.
    fn centre(rig: &Rig, key: &str) -> Pos2 {
        rig.rect(key).center()
    }

    /// The line between the rack's rows `above` and `below`.
    fn between(rig: &Rig, above: &str, below: &str) -> Pos2 {
        let (a, b) = (rig.rect(above), rig.rect(below));
        pos2(a.center().x, (a.bottom() + b.top()) / 2.0)
    }

    #[test]
    fn the_tree_that_is_kept_follows_what_it_shows() {
        use std::sync::Arc;

        use craft::behavior::DisplayOrder;

        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let rows = |rig: &mut Rig| {
            rig.frames(2);
            Arc::clone(rig.app().browser.tree.as_ref().expect("a tree is kept between frames"))
        };
        let before = rows(&mut rig);
        assert!(Arc::ptr_eq(&before, &rows(&mut rig)), "an idle frame reuses the rows and their index");
        assert!(before.get("browser.channel0").unwrap().current && !before.get("browser.channel2").unwrap().current);
        assert!(before.get("browser.history.0").is_none());

        rig.run("channel.select", json!({"channel": 2}));
        let selected = rows(&mut rig);
        assert!(selected.get("browser.channel2").unwrap().current && !selected.get("browser.channel0").unwrap().current);
        rig.run("channel.step", json!({"channel": 0, "step": 4}));
        assert!(rows(&mut rig).get("browser.history.0").unwrap().current);
        rig.run("edit.undo", json!({}));
        assert!(!rows(&mut rig).get("browser.history.redo0").unwrap().current);
        rig.h.state_mut().browser.closed.push("channels");
        let closed = rows(&mut rig);
        assert!(!(0..closed.len()).any(|at| closed.key(at).starts_with("browser.channel")));
        rig.h.state_mut().browser.tab = Tab::Plugins;
        let plugins = rows(&mut rig);
        assert!((0..plugins.len()).all(|at| !plugins.key(at).starts_with("browser.pattern")));
        assert!((0..plugins.len()).any(|at| plugins.key(at).starts_with("browser.plugin.")));
    }

    #[test]
    fn playing_keeps_the_tree_live_for_external_changes_and_keyboard_navigation() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let folder = "browser.folder.project";
        let patterns = "browser.folder.patterns";
        rig.run("transport.play", json!({}));
        rig.frames(4);
        assert!(rig.has(patterns));
        rig.h.state_mut().browser.closed.push("project");
        rig.frames(4);
        assert!(rig.has(folder) && !rig.has(patterns));
        rig.click(folder);
        rig.send("ui.move", json!({"id": "rack.0.name"}));
        rig.frames(4);
        assert!(rig.has(patterns));
        rig.key("ArrowDown");
        assert_eq!(rig.app().browser.cursor.as_deref(), Some(patterns));
        rig.frames(4);
        rig.key("ArrowUp");
        assert_eq!(rig.app().browser.cursor.as_deref(), Some(folder));
    }

    /// Press the clear button of the nonempty search field.
    fn clear_search(rig: &mut Rig) {
        let tree = rig.tree();
        let clear = tree
            .find_key("browser.search")
            .into_iter()
            .flat_map(|field| tree.children_of(field))
            .find(|node| tree.role_of(*node) == Some(Role::BUTTON))
            .and_then(|node| tree.bounds_of(node))
            .expect("the nonempty search has a clear button");
        rig.click_at(clear.center(), json!({}));
    }

    #[test]
    fn the_search_clear_button_restores_the_tree() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("tools.browserFind", json!({}));
        rig.text("zzzz");
        assert!(rig.has("browser.found.none"));
        clear_search(&mut rig);
        assert!(rig.app().browser.query.is_empty());
        assert!(rig.has("browser.folder.project") && !rig.has("browser.found.none"));
    }

    #[test]
    fn search_takes_the_keyboard_and_the_arrows_walk_the_rows() {
        // On the rig's tiled desk, where the rack, the mixer and the playlist are all in sight to drop onto.
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);

        // Typing in Find narrows the tree and plays nothing on the typing keyboard.
        rig.run("tools.browserFind", json!({}));
        rig.text("zzzz");
        rig.h.key_down(Key::Z);
        rig.frames(3);
        assert_eq!(rig.value("browser.search").as_deref(), Some("zzzz"));
        assert!(rig.app().held.is_empty(), "no note while the search field has the caret");
        assert!(rig.has("browser.found.none"), "{:?}", rig.keys("browser."));
        rig.h.key_up(Key::Z);
        rig.frames(1);
        // Escape clears the search and hands the keyboard back.
        rig.key("Escape");
        assert_eq!(rig.app().browser.query.as_str(), "");
        rig.h.key_down(Key::X);
        rig.frames(3);
        assert_eq!(rig.app().held.len(), 1, "and the typing keyboard plays again");
        rig.h.key_up(Key::X);
        rig.frames(1);

        // A click gives the tree the keys (and closes the section clicked). Up and Down walk the
        // rows; Right and Left open and close a folder.
        rig.click("browser.folder.project");
        let at = |rig: &Rig| {
            (
                rig.app().browser.cursor.clone().unwrap_or_default(),
                rig.app().browser.closed.contains(&"project"),
                rig.app().browser.closed.contains(&"patterns"),
            )
        };
        assert_eq!(at(&rig), ("browser.folder.project".to_string(), true, false));
        for (key, cursor, project, patterns) in [
            ("ArrowRight", "browser.folder.project", false, false),
            ("ArrowDown", "browser.folder.patterns", false, false),
            ("ArrowLeft", "browser.folder.patterns", false, true),
            ("ArrowRight", "browser.folder.patterns", false, false),
            ("ArrowUp", "browser.folder.project", false, false),
        ] {
            rig.key(key);
            assert_eq!(at(&rig), (cursor.to_string(), project, patterns), "{key}");
        }

        // A SoundFont in an added folder: Enter on its row adds a channel that plays it.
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
        rig.run("browser.addFolder", json!({"path": folder}));
        rig.h.state_mut().browser.tab = Tab::Files;
        rig.frames(3);
        rig.click(&format!("browser.dir.{folder}"));
        let keys = row(&rig, "Keys.sf2");
        rig.click(&keys);
        // Field values alone announce the file facts without showing them. Each also needs
        // visible text inside the details panel.
        let details = rig.rect("browser.about");
        let about = rig.app().browser.about.as_ref().expect("the selected file has details");
        let tree = rig.tree();
        for value in ["Keys", about.date.as_str(), about.size.as_str(), about.path.as_str()] {
            let shown = tree.keys().into_iter().any(|node| {
                tree.role_of(node) == Some(Role::LABEL)
                    && tree.value_of(node) == Some(value)
                    && tree.bounds_of(node).is_some_and(|rect| rect.is_positive() && details.contains(rect.center()))
            });
            assert!(shown, "the selected file's details include {value:?}");
        }
        let channels = rig.app().session.project.channels.len();
        rig.key("Enter");
        let project = &rig.app().session.project;
        let added = project.channels.last().unwrap();
        assert_eq!(project.channels.len(), channels + 1);
        assert_eq!((added.name.as_str(), added.plugin.kind), ("Keys", PluginKind::SoundFont));
        assert!(added.plugin.sample.ends_with("Keys.sf2"), "{}", added.plugin.sample);

        // Rows drag out of the browser. An audio file let go between the second and third rows is
        // a new sampler channel there.
        let (boom, tick) = (row(&rig, "Boom.wav"), row(&rig, "Tick.wav"));
        rig.drag(centre(&rig, &boom), between(&rig, "rack.1.name", "rack.2.name"));
        assert_eq!(names(&rig), ["Kick", "Clap", "Boom", "Hat", "Snare", "Keys"]);
        // On the middle of a sampler's row it replaces the sample; on a drum synth's it cannot, and is a new channel.
        rig.drag(centre(&rig, &tick), centre(&rig, "rack.2.name"));
        let project = rig.app().session.project.clone();
        assert!(project.channels.len() == 6 && project.channels[2].plugin.sample.ends_with("Tick.wav"), "{:?}", names(&rig));
        rig.drag(centre(&rig, &tick), centre(&rig, "rack.0.name"));
        assert_eq!(names(&rig)[..2], ["Kick", "Tick"]);
        // A SoundFont only loads into a SoundFont player; anywhere else it brings its own.
        rig.drag(centre(&rig, &keys), centre(&rig, "rack.3.name"));
        assert_eq!((names(&rig).len(), names(&rig)[4].as_str()), (8, "Keys"));
        // On the playlist an audio file is a channel and its clip on the track and the beat under the pointer.
        let beat = crate::playlist::View::default().px_per_tick() * 96.0;
        let on_track = |rig: &Rig, track: &str, beats: f32| pos2(rig.rect("playlist.ruler").left() + beats * beat, rig.rect(track).center().y);
        rig.drag(centre(&rig, &boom), on_track(&rig, "playlist.track2.name", 2.3));
        let project = rig.app().session.project.clone();
        let (clip, take) = (project.clips.last().unwrap(), project.channels.last().unwrap());
        assert_eq!((project.channels.len(), take.name.as_str(), clip.track, clip.start), (9, "Boom", 2, 192));
        assert_eq!(clip.source, ClipSource::Audio { channel: take.id });
        // Outside any panel that takes it, a drag does nothing.
        rig.drag(centre(&rig, &boom), centre(&rig, "browser.search"));
        assert_eq!(rig.app().session.project.channels.len(), 9);

        // A pattern goes onto the playlist as a clip of it; an instrument onto the rack, an effect onto a mixer track.
        rig.h.state_mut().browser.tab = Tab::All;
        rig.h.state_mut().browser.closed.extend(["files", "channels", "history", "generators"]);
        rig.frames(3);
        rig.drag(centre(&rig, "browser.pattern0"), on_track(&rig, "playlist.track4.name", 4.1));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((clip.track, clip.start, &clip.source), (4, 384, &ClipSource::Pattern { index: 0 }));
        rig.drag(centre(&rig, "browser.plugin.reverb"), centre(&rig, "mixer.2.volume"));
        let project = rig.app().session.project.clone();
        assert_eq!(project.mixer[2].effects.iter().map(|fx| fx.plugin.kind).collect::<Vec<_>>(), [PluginKind::Reverb]);
        // An effect is nothing to the rack, and an instrument nothing to the mixer.
        rig.drag(centre(&rig, "browser.plugin.reverb"), centre(&rig, "rack.0.name"));
        rig.h.state_mut().browser.closed.retain(|key| *key != "generators");
        rig.h.state_mut().browser.closed.push("effects");
        rig.frames(3);
        rig.drag(centre(&rig, "browser.plugin.pluck"), centre(&rig, "mixer.2.volume"));
        let project = rig.app().session.project.clone();
        assert_eq!((project.channels.len(), project.mixer[2].effects.len()), (9, 1));
        // At the top of the first row: the line over it.
        let over = pos2(centre(&rig, "rack.0.name").x, rig.rect("rack.0.name").top() + 1.0);
        rig.drag(centre(&rig, "browser.plugin.pluck"), over);
        assert_eq!((names(&rig).len(), names(&rig)[0].as_str()), (10, "Pluck"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_preset_row_never_loads_another_plugins_preset_of_the_same_name() {
        crate::rig::scratch_data();
        let mut s = Session::default();
        let channel = s.execute("channel.add", &json!({"kind": "additive"})).unwrap()["channel"].as_u64().unwrap() as usize;
        s.execute("channel.select", &json!({"channel": channel})).unwrap();
        s.execute("mixer.addEffect", &json!({"insert": 1, "kind": "multiband"})).unwrap();
        s.execute("mixer.select", &json!({"insert": 1})).unwrap();
        let mut rig = Rig::with(s, 1.0 / 60.0);
        let before = rig.app().session.project.clone();
        for (query, row) in [("bell", "browser.preset.fm.Bell"), ("loud", "browser.preset.limiter.Loud")] {
            rig.run("tools.browserFind", json!({"query": query}));
            rig.frames(3);
            rig.click(row);
            rig.key("Enter");
            assert_eq!(*rig.app().session.project, *before, "{row} loaded another plugin's preset");
            assert!(!rig.app().status.is_empty(), "{row} says why");
        }
        // The rows of the plugins that are there load their own.
        rig.click("browser.preset.multiband.Loud");
        rig.key("Enter");
        rig.run("tools.browserFind", json!({"query": "bell"}));
        rig.frames(3);
        rig.click("browser.preset.additive.Bell");
        rig.key("Enter");
        let project = &rig.app().session.project;
        assert!(project.mixer[1].effects[0].plugin != before.mixer[1].effects[0].plugin, "{}", rig.app().status);
        assert!(project.channels[channel].plugin != before.channels[channel].plugin, "{}", rig.app().status);
    }

    #[test]
    fn a_preset_row_is_loaded_by_dragging_it_not_by_clicking_it() {
        crate::rig::scratch_data();
        let mut s = Session::default();
        let channel = s.execute("channel.add", &json!({"kind": "additive"})).unwrap()["channel"].as_u64().unwrap() as usize;
        s.execute("channel.select", &json!({"channel": channel})).unwrap();
        let mut rig = Rig::with(s, 1.0 / 60.0);
        let before = rig.app().session.project.clone();
        rig.run("tools.browserFind", json!({"query": "bell"}));
        rig.frames(3);
        rig.click("browser.preset.additive.Bell");
        rig.double_click("browser.preset.additive.Bell");
        assert_eq!(*rig.app().session.project, *before, "a click or a double click loaded the preset");
        let row = centre(&rig, "browser.preset.additive.Bell");
        rig.drag(row, centre(&rig, &format!("rack.{channel}.name")));
        let project = &rig.app().session.project;
        assert_eq!(project.channels.len(), before.channels.len());
        assert!(project.channels[channel].plugin != before.channels[channel].plugin, "{}", rig.app().status);
    }

    #[test]
    fn a_preset_dragged_out_of_the_browser_is_loaded_into_a_channel_or_added_with_it() {
        let instrument = presets::FACTORY.iter().find(|p| p.kind.is_generator()).unwrap();
        let effect = presets::FACTORY.iter().find(|p| !p.kind.is_generator() && !p.params.is_empty()).unwrap();
        let (sound, fx) = (DragPayload::Preset(instrument.kind, instrument.name.into()), DragPayload::Preset(effect.kind, effect.name.into()));
        assert!(sound.loads_into(instrument.kind) && !fx.loads_into(instrument.kind) && fx.on_rack(Some(1), 0).is_none());
        let mut s = Session::default();
        let with_preset = |preset: &presets::Preset| {
            let mut plugin = loopcraft_project::Plugin::new(preset.kind);
            for (id, value) in preset.params {
                plugin.set_by_id(id, *value);
            }
            plugin
        };
        let offer = |s: &mut Session, offered: Option<(&'static str, serde_json::Value)>| {
            let (command, params) = offered.unwrap();
            s.execute(command, &params).unwrap()
        };
        let before = s.project.channels.len();
        offer(&mut s, sound.on_rack(None, 0));
        let added = &s.project.channels[0];
        assert!(s.project.channels.len() == before + 1 && added.plugin.kind == instrument.kind);
        assert_eq!(added.plugin, with_preset(instrument));
        // Adding an effect reads its own files only: the channel's missing sample is not reported.
        s.execute("channel.add", &json!({"kind": "sampler", "sample": "no-such-file.wav"})).unwrap();
        for insert in [2, 3, 2] {
            let reply = offer(&mut s, fx.on_mixer(insert));
            assert_eq!(reply["warnings"], json!([]));
        }
        assert_eq!(s.project.mixer[2].effects.len(), 2, "a second drop adds a slot and keeps the first");
        assert_eq!(s.project.mixer[3].effects[0].plugin, with_preset(effect));
        assert!(sound.on_mixer(2).is_none());
    }

    #[test]
    fn automation_clips_are_listed_searched_starred_and_dragged_onto_the_playlist() {
        crate::rig::scratch_data();
        let mut session = Session::default();
        session.execute("automation.add", &json!({"target": {"type": "insert-volume", "insert": 2}, "name": "Fade in"})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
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
        let beat = crate::playlist::View::default().px_per_tick() * 96.0;
        let (clips, steps) = (rig.app().session.project.clips.len(), rig.app().session.history().0.len());
        let on_grid = pos2(ruler.left() + 4.1 * beat, track.center().y);
        assert!(rig.rect("playlist.grid").contains(on_grid));
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": [on_grid.x, on_grid.y]}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!(project.clips.len(), clips + 1);
        assert_eq!((clip.track, clip.start, &clip.source), (4, 384, &ClipSource::Automation { index: 0 }));
        assert_eq!(rig.app().session.history().0.len(), steps + 1);
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // Onto a track's name, the same on that track at the start of the song.
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": "playlist.track3.name"}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((project.clips.len(), clip.track, clip.start, &clip.source), (clips + 1, 3, 0, &ClipSource::Automation { index: 0 }));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // Anywhere on a track's header: below the name of a tall track, too.
        rig.run("playlist.trackHeight", json!({"track": 5, "height": "large"}));
        // The colour stripe spans the full height, while the name sits above the buttons.
        let name = rig.rect("playlist.track5.name");
        let head = rig.rect("playlist.track5.color").union(name);
        let below = pos2(name.center().x, head.bottom() - 9.0);
        assert!(below.y > name.bottom() + 4.0, "{head:?} {name:?}");
        let clips = rig.app().session.project.clips.len();
        rig.send("ui.drag", json!({"from": "browser.automation0", "to": [below.x, below.y]}));
        let project = rig.app().session.project.clone();
        let clip = project.clips.last().unwrap();
        assert_eq!((project.clips.len(), clip.track, &clip.source), (clips + 1, 5, &ClipSource::Automation { index: 0 }));
        rig.run("edit.undo", json!({}));
        assert_eq!(rig.app().session.project.clips.len(), clips);
        // And in the strip between the header and the grid.
        let grid = rig.rect("playlist.grid");
        let edge = pos2(grid.left() - 3.0, below.y);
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
        let starred = |rig: &Rig| rig.app().session.project.automation.iter().map(|a| (a.name.clone(), a.favorite)).collect::<Vec<_>>();
        assert_eq!(starred(&rig), [("Fade in".to_string(), false), ("Tempo ramp".to_string(), true)]);
        assert!(loopcraft_engine::library::favorite_items().iter().all(|item| !item.starts_with("browser.automation")), "kept in the project, not per user");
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
    fn nested_browser_folders_indent_less_than_a_disclosure_but_still_toggle_independently() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        let divider = rig.rect("dock.browser").center();
        rig.drag(divider, egui::pos2(0.0, divider.y));
        let project = rig.rect("browser.folder.project.toggle");
        let patterns = rig.rect("browser.folder.patterns.toggle");
        assert!(project.left() < patterns.left() && patterns.left() < project.right(), "{project:?} and {patterns:?}");
        assert!(rig.has("browser.pattern0"));
        rig.click_at(patterns.center(), json!({}));
        assert!(rig.has("browser.folder.patterns") && !rig.has("browser.pattern0"));
        rig.click_at(patterns.center(), json!({}));
        assert!(rig.has("browser.pattern0"));
    }

    #[test]
    fn tags_and_search_share_one_line_in_the_default_browser() {
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("view.browser", json!({"open": true}));
        let (tags, search) = (rig.rect("browser.tags"), rig.rect("browser.search"));
        assert!(tags.right() <= search.left() && search.y_range().contains(tags.center().y), "{tags:?} and {search:?}");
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
        let found: Vec<String> = rig.app().browser.found.as_ref().map(|f| f.files.iter().map(|(_, path, _)| path.clone()).collect()).unwrap_or_default();
        assert_eq!(found, [first.clone(), second.clone()]);
        assert!(!rig.has(&format!("browser.file.{ride}")), "the neighbours are not listed yet");

        let before = (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len());
        let row = format!("browser.found.{second}");
        rig.send("ui.click", json!({"id": row, "button": "secondary"}));
        rig.click(&format!("{row}.menu.openContainingFolder"));
        // Its own folder is open, with the file selected and in view, and nothing else searched or narrowed.
        let st = &rig.app().browser;
        assert_eq!((st.cursor.clone().unwrap(), st.query.as_str(), st.filter.len()), (format!("browser.file.{second}"), "", 0));
        assert!(rig.has(&format!("browser.file.{second}")) && rig.has(&format!("browser.file.{ride}")));
        let mut open: Vec<String> = rig.app().browser.listing.paths().map(str::to_owned).collect();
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
        assert_eq!(rig.focused(), Some(format!("browser.file.{second}")));
        let neighbour = rig.h.get_by_role_and_label(egui::accesskit::Role::TreeItem, "ride.wav");
        assert_eq!(neighbour.accesskit_node().is_selected(), Some(false));
        // A neighbour is a click away from being heard.
        rig.click(&format!("browser.file.{ride}"));
        assert_eq!(rig.app().browser.info.as_ref().map(|(of, _)| of.clone()), Some(ride));

        // A folder taken away since the search: the browser says so and stays as it is.
        rig.run("tools.browserFind", json!({"query": "kick"}));
        rig.click("browser.tab.files");
        std::fs::remove_dir_all(&acoustic).unwrap();
        rig.send("ui.click", json!({"id": row, "button": "secondary"}));
        rig.click(&format!("{row}.menu.openContainingFolder"));
        // The search is read again (the gone file leaves it) and the message stays.
        assert!(rig.app().status.contains("no longer in your folders"), "{}", rig.app().status);
        assert!(!rig.has(&row) && rig.has(&format!("browser.found.{first}")));
        let st = &rig.app().browser;
        assert_eq!((st.query.as_str(), st.cursor.clone().unwrap()), ("kick", row.clone()));
        assert_eq!(before, (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len()));

        // The other cached kick is now a directory with the very same path.
        std::fs::remove_file(&first).unwrap();
        std::fs::create_dir(&first).unwrap();
        let replaced = format!("browser.found.{first}");
        rig.send("ui.click", json!({"id": replaced, "button": "secondary"}));
        rig.click(&format!("{replaced}.menu.openContainingFolder"));
        assert!(rig.app().status.contains("no longer in your folders"));
        let st = &rig.app().browser;
        assert_eq!((st.query.as_str(), st.cursor.as_ref().unwrap()), ("kick", &replaced));
        assert!(!rig.has(&replaced));

        // Searched for, then its folder opened from the result.
        let open = |rig: &mut crate::rig::Rig, query: &str, path: &str| {
            rig.run("tools.browserFind", json!({"query": query}));
            rig.click("browser.tab.files");
            let row = format!("browser.found.{path}");
            rig.send("ui.click", json!({"id": row, "button": "secondary"}));
            rig.click(&format!("{row}.menu.openContainingFolder"));
            assert_eq!(rig.app().browser.cursor.clone().unwrap(), format!("browser.file.{path}"));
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
        assert_eq!(rig.app().browser.info.as_ref().map(|(of, _)| of.clone()), Some(conga));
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
        assert_eq!(rig.app().browser.tab, Tab::Favorites);
        assert_eq!(rig.app().browser.cursor.clone().unwrap(), favorite);
        assert!(rig.has(&favorite));
        assert!(rig.app().status.contains("add a folder closer"), "{}", rig.app().status);
        rig.run("browser.addFolder", json!({"path": text(ninth)}));
        rig.send("ui.click", json!({"id": favorite, "button": "secondary"}));
        rig.click(&format!("{favorite}.menu.openContainingFolder"));
        assert_eq!(rig.app().browser.cursor.clone().unwrap(), format!("browser.file.{bell}"));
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
            assert_eq!(rig.app().browser.info.as_ref().map(|(of, _)| of.clone()), Some(neighbour));
        }
        assert_eq!(before, (rig.app().session.channel, rig.app().session.project.channels.len(), rig.app().session.history().0.len()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn reread_all_folders_shows_files_made_and_removed_since() {
        let dir = crate::rig::sandbox("browser-reread");
        let gone = dir.join("Gone");
        std::fs::create_dir_all(&gone).unwrap();
        let wav = |name: &str| crate::tests_journeys::write_wav(&dir.join(name), 4_800, |i| (i as f32 * 0.05).sin() * 0.3);
        wav("a.wav");
        let text = |path: std::path::PathBuf| path.to_string_lossy().into_owned();
        let (folder, a, kick) = (text(dir.clone()), text(dir.join("a.wav")), text(dir.join("kick.wav")));
        let mut rig = Rig::with(Session::default(), 1.0 / 60.0);
        rig.run("browser.addFolder", json!({"path": folder}));
        rig.click("browser.tab.files");
        rig.click(&format!("browser.dir.{folder}"));
        rig.click(&format!("browser.dir.{}", text(gone.clone())));
        assert!(rig.app().browser.listing.contains(&text(gone.clone())));
        rig.click("browser.search");
        rig.text("kick");
        assert!(rig.has("browser.found.none"));
        let reread = |rig: &mut Rig| {
            rig.click("browser.options");
            rig.click("browser.options.menu.reread");
        };

        // A file made since shows in the same search, and in its folder once the search is cleared.
        wav("kick.wav");
        reread(&mut rig);
        assert!(rig.has(&format!("browser.found.{kick}")) && !rig.has("browser.found.none"));
        clear_search(&mut rig);
        assert!(rig.has(&format!("browser.file.{kick}")) && rig.has(&format!("browser.file.{a}")));

        // A file removed since leaves its folder, and a folder removed since closes.
        std::fs::remove_file(dir.join("a.wav")).unwrap();
        std::fs::remove_dir(&gone).unwrap();
        reread(&mut rig);
        assert!(!rig.has(&format!("browser.file.{a}")) && rig.has(&format!("browser.file.{kick}")));
        assert!(!rig.app().browser.listing.contains(&text(gone)));
        let _ = std::fs::remove_dir_all(dir);
    }
}
