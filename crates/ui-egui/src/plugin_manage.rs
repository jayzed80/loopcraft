//! The Plugins tool window: installed plugins and where to look for them.

use craft::behavior::{ColumnKey, ColumnWidth, DisplayOrder, IconId, ItemSource, keyed};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{CollectionEvent, ColumnKind, ColumnSpec, Gap, Props as _, Show as _, ShowCollection as _, ShowContainer as _, ToggleColumn};
use craft::ui::display::Text;
use craft::ui::layout::CellAlign;
use craft::ui::layout_components::{Grid, Stack};
use craft::ui::list::{List, ListRow, RowEvent, ToggleCell, ToggleFace, ToggleState, TrailingFace, TrailingPart};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Label;
use egui::Ui;
use loopcraft_engine::{hosting, prefs};
use loopcraft_project::PluginKind;
use serde_json::{Map, Value, json};

use crate::dialogs::Then;
use crate::{FileDialog, LoopcraftApp};

const FAVORITE: ColumnKey = ColumnKey::new("favorite");
const NAME: ColumnKey = ColumnKey::new("name");
const SHOWN: ColumnKey = ColumnKey::new("shown");

/// The rows the folder list shows before scrolling.
const FOLDERS_SHOWN: u16 = 4;

/// One row of a plugin list: its automation key, its name, the dimmer detail after it, and the two toggles.
pub(crate) struct Line {
    pub(crate) key: String,
    pub(crate) name: String,
    pub(crate) detail: String,
    pub(crate) favorite: bool,
    pub(crate) shown: bool,
}

/// The rows of a plugin list, keyed by position.
pub(crate) struct Lines(pub(crate) Vec<Line>);

impl DisplayOrder<usize> for Lines {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<std::borrow::Cow<'_, str>> {
        self.0.get(at).map(|line| std::borrow::Cow::Borrowed(line.name.as_str()))
    }
}

impl ItemSource<usize> for Lines {
    fn toggled(&self, at: usize, column: &ColumnKey) -> bool {
        self.0.get(at).is_some_and(|line| if *column == FAVORITE { line.favorite } else { line.shown })
    }
}

/// Options ▸ Manage plugins: every instrument and effect with a star (listed first) and a lamp (lit while it is on
/// offer in the pickers, the browser and the menus), the folders of one's own, and the look for installed plugins.
pub(crate) fn body(app: &mut LoopcraftApp, ui: &mut Ui) {
    // Keep the scan controls with the installed catalogue, in reach even with a long built-in list.
    static COLUMNS: [ColumnWidth; 2] = [ColumnWidth::fill(3.0), ColumnWidth::fill(4.0)];
    Grid::new(&COLUMNS).fill_width().gap(Gap::Section).cells(CellAlign::Top).show(ui, |ui, _| {
        built_ins(app, ui);
        Stack::new().fill_width().show(ui, |ui, _| {
            installed(app, ui);
            folders(app, ui);
            scan(app, ui);
        });
    });
}

/// The list of one section: a star column, the name and a lamp column for "on offer", each header with its long name.
fn list<'a>(label: &'static str, name_header: &'static str, name_tip: &'static str, offer_tip: &'static str) -> List<'a, usize> {
    List::<usize>::new(label).max_rows(10).columns(vec![
        ColumnSpec::toggle(FAVORITE, Label::Empty, ToggleColumn::sweepable()).icon(IconId::new("star")).tip("Starred plugins are listed first"),
        ColumnSpec::new(NAME, name_header, ColumnWidth::fill(1.0)).tip(name_tip),
        ColumnSpec::new(SHOWN, "on offer", ColumnWidth::Controls(2.5)).kind(ColumnKind::Toggle(ToggleColumn::sweepable())).tip(offer_tip),
    ])
}

/// A row with its star and lamp cells, keyed `<line.key>.favorite` and `<line.key>.shown`.
fn row<'a>(line: &Line, owner: &str, icx: &craft::ui::contract::ItemCx<'_, '_, usize>) -> ListRow<'a> {
    let star = ToggleFace::icons(IconId::new("star_filled"), IconId::new("star"));
    ListRow::new(line.name.clone())
        .cells(icx.cells())
        .state(icx.row.clone())
        .detail(line.detail.clone())
        .toggle(
            ToggleCell::new(FAVORITE, star, ToggleState::of(line.favorite), format!("{owner}, list first"))
                .tooltip("List this plugin first")
                .key(format!("{}.favorite", line.key))
                .always_visible()
                .on_tone(Tone::Accent),
        )
        .toggle(
            ToggleCell::new(SHOWN, ToggleFace::Lamp, ToggleState::of(line.shown), format!("{owner}, offer in pickers"))
                .tooltip("Offer this plugin in the pickers, the browser and the menus")
                .key(format!("{}.shown", line.key)),
        )
}

/// Runs `options.plugins` for each toggle that landed: `who` names the plugin of a row by the parameter it is
/// given under; the lamp is "on offer", so the command's `hidden` is its opposite.
fn toggles<E>(app: &mut LoopcraftApp, events: &[CollectionEvent<usize, E>], who: impl Fn(usize) -> Option<(&'static str, Value)>) {
    for event in events {
        let CollectionEvent::Toggle(edit) = event else { continue };
        let Some(cell) = edit.landed() else { continue };
        let Some((field, id)) = who(cell.key) else { continue };
        let mut params = Map::new();
        params.insert(field.to_string(), id);
        if cell.column == FAVORITE {
            params.insert("favorite".into(), json!(cell.on));
        } else {
            params.insert("hidden".into(), json!(!cell.on));
        }
        app.exec("options.plugins", Value::Object(params));
    }
}

/// LoopCraft's own instruments and effects: each offered or not, and a favourite or not.
fn built_ins(app: &mut LoopcraftApp, ui: &mut Ui) {
    let options = prefs::stored().workspace;
    let lines = Lines(
        PluginKind::ALL
            .iter()
            .map(|kind| Line {
                key: format!("plugins.{}", kind.id()),
                name: kind.label().to_string(),
                detail: if kind.is_generator() { "Instrument" } else { "Effect" }.to_string(),
                favorite: options.favorite_plugins.contains(kind.id()),
                shown: !options.hidden_plugins.contains(kind.id()),
            })
            .collect(),
    );
    let out =
        list("Built-in plugins", "Built-in (★ listed first)", "LoopCraft's own instruments and effects", "On offer in the pickers, the browser and the menus")
            .tooltip("Offer this plugin in the pickers, the browser and the menus, and star the ones listed first")
            .automation_key("plugins.list")
            .show_items(ui, &lines, &mut |key, icx| row(&lines.0[*key], "{row}", icx));
    toggles(app, &out.events, |n| PluginKind::ALL.get(n).map(|kind| ("kind", json!(kind.id()))));
}

/// The plugins installed on the computer, each offered or not and a favourite or not.
fn installed(app: &mut LoopcraftApp, ui: &mut Ui) {
    let found = hosting::installed_plugins();
    // A name and format usually identify a plugin. Count once across the entire list,
    // including rows scrolled out of sight, so matching ones can also give their file and id.
    let mut counts = std::collections::HashMap::new();
    for f in &found {
        *counts.entry((f.name.as_str(), f.format)).or_insert(0usize) += 1;
    }
    let options = prefs::stored().workspace;
    let lines = Lines(
        found
            .iter()
            .enumerate()
            .map(|(n, f)| {
                let key = f.key();
                Line {
                    key: format!("plugins.installed.{n}"),
                    name: f.name.clone(),
                    detail: if f.vendor.is_empty() { f.format.label().to_string() } else { format!("{} · {}", f.vendor, f.format.label()) },
                    favorite: options.favorite_installed.contains(&key),
                    shown: !options.hidden_installed.contains(&key),
                }
            })
            .collect(),
    );
    let out = list("Installed plugins", "Installed (CLAP and VST3)", "The CLAP and VST3 plugins installed on this computer", "On offer in the plugin picker")
        .empty("No installed plugins were found yet.")
        .tooltip("Offer this plugin in the plugin picker, and star the ones listed first")
        .automation_key("plugins.installed")
        .show_items(ui, &lines, &mut |key, icx| {
            let f = &found[*key];
            let format = f.format.label();
            let owner = if counts.get(&(f.name.as_str(), f.format)).is_some_and(|n| *n > 1) {
                format!("{{row}}, {format}, {}, {}", f.path, f.id)
            } else {
                format!("{{row}}, {format}")
            };
            row(&lines.0[*key], &owner, icx)
        });
    toggles(app, &out.events, |n| (n < found.len()).then(|| ("installed", json!(n))));
}

/// The folders of one's own the plugins are looked for in besides the standard ones, each with its button to drop it.
fn folders(app: &mut LoopcraftApp, ui: &mut Ui) {
    let folders = prefs::stored().workspace.plugin_folders;
    Text::new("Also look in").show(ui);
    if folders.is_empty() {
        return;
    }
    const REMOVE: TrailingPart = TrailingPart::new(0);
    let rows: Vec<_> = (0..folders.len()).collect();
    let out = List::new("Also look in")
        .max_rows(FOLDERS_SHOWN)
        .automation_key("plugins.folders")
        .tooltip("Additional folders to look for installed plugins in")
        .show_items(ui, &keyed(&rows, |n| *n), &mut |n, _| {
            let folder = folders.get(*n).cloned().unwrap_or_default();
            let remove = TrailingFace::Icon(IconSpec::svg(crate::glyphs::Icon::Delete.id()));
            ListRow::new(folder.clone())
                .tooltip(folder.clone())
                .automation_key(format!("plugins.folder.{n}"))
                .trailing_part(REMOVE, remove, format!("{folder}, stop looking in this folder"))
                .trailing_key(format!("plugins.folder.{n}.remove"))
        });
    for event in out.events {
        if let CollectionEvent::Item(n, RowEvent::Trailing { part: REMOVE, .. }) = event
            && let Some(folder) = folders.get(n)
        {
            app.exec("plugin.folders", json!({"remove": folder}));
        }
    }
}

/// Add a folder, look again, and what the last look found.
fn scan(app: &mut LoopcraftApp, ui: &mut Ui) {
    let status = hosting::scan_status();
    let count = hosting::installed_plugins().len();
    let said = match (status.busy, status.looked, status.skipped.len()) {
        (true, ..) => "Looking for plugins…".to_string(),
        (false, false, _) => String::new(),
        (false, true, 0) => format!("{count} found"),
        (false, true, left) => format!("{count} found, {left} left out"),
    };
    let hint = if status.skipped.is_empty() {
        "What the last look for installed plugins found".to_string()
    } else {
        format!("Left out:\n{}", status.skipped.join("\n"))
    };
    let (add, rescan) = ui
        .horizontal(|ui| {
            let add = Button::new("Add folder…")
                .tooltip("Look for installed plugins in a folder of your own too")
                .automation_key("plugins.addFolder")
                .show(ui)
                .clicked();
            let rescan = Button::new("Rescan")
                .enabled(!status.busy)
                .tooltip("Look for installed plugins again: each file is opened by a process of its own, so a plugin that crashes is only left out")
                .automation_key("plugins.rescan")
                .show(ui)
                .clicked();
            Text::new(said).automation_key("plugins.scanStatus").tooltip(hint).show(ui);
            (add, rescan)
        })
        .inner;
    if add {
        // The command adds the folder and looks again only when the folder was added.
        app.pick(FileDialog::PluginFolder, Then::Folder("plugin.addFolder", json!({})));
    }
    if rescan {
        app.exec("plugin.rescan", json!({}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugin_scan_controls_open_beside_the_built_in_list_and_inside_the_window() {
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 0.25);
        rig.run("options.plugins", serde_json::json!({"open": true}));
        rig.frames(4);
        let window = rig.rect("workspace.plugins");
        let list = rig.rect("plugins.list");
        let rescan = rig.rect("plugins.rescan");
        assert!(window.contains_rect(rescan) && list.right() <= rescan.left(), "{window:?} {list:?} {rescan:?}");
    }
    fn check_plugin_controls(rig: &crate::rig::Rig, key: &str, owner: &str, favorite: bool) {
        use craft::behavior::Mixed;
        use craft::ui::contract::Role;

        let tree = rig.tree();
        for (part, action, on) in [("shown", "offer in pickers", true), ("favorite", "list first", favorite)] {
            let name = format!("{owner}, {action}");
            let nodes = tree.find_key(&format!("{key}.{part}"));
            let node = nodes.into_iter().find(|node| tree.role_of(*node) == Some(Role::SWITCH)).unwrap_or_else(|| panic!("missing switch for {name}"));
            assert_eq!(tree.name_of(node), Some(name.as_str()));
            assert_eq!(tree.toggled_of(node), Some(Mixed::Same(on)), "{name}");
        }
    }

    /// Every row's light and star look alike, as does every folder's ×. A screen reader
    /// names each by its plugin or folder.
    #[test]
    fn manage_plugins_names_each_control_by_its_plugin_or_folder() {
        use craft::ui::contract::Role;
        crate::pickers::tests::installed();
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("options.set", json!({"plugin_folders": ["c:/my plugins"]}));
        rig.run("options.plugins", json!({"installed": 0, "favorite": true}));
        rig.run("options.plugins", json!({"open": true}));
        rig.frames(4);
        check_plugin_controls(&rig, "plugins.sampler", PluginKind::Sampler.label(), false);
        check_plugin_controls(&rig, "plugins.installed.0", "Keys, CLAP", true);
        let tree = rig.tree();
        assert!(
            tree.find_key("plugins.folder.0.remove")
                .into_iter()
                .any(|node| { tree.role_of(node) == Some(Role::BUTTON) && tree.name_of(node) == Some("c:/my plugins, stop looking in this folder") })
        );
    }

    #[test]
    fn installed_controls_distinguish_plugins_with_the_same_name() {
        crate::pickers::tests::installed();
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        rig.run("options.plugins", json!({"open": true}));
        rig.frames(4);
        check_plugin_controls(&rig, "plugins.installed.5", "Echo, VST3", false);
        check_plugin_controls(&rig, "plugins.installed.6", "Echo, CLAP, echo.clap, one", false);
        check_plugin_controls(&rig, "plugins.installed.7", "Echo, CLAP, echo.clap, two", false);
    }

    #[test]
    fn every_plugin_folder_is_listed_with_its_remove_button() {
        let dir = crate::rig::sandbox("plugin-folders");
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
        for n in 0..6 {
            let folder = dir.join(format!("f{n}"));
            std::fs::create_dir_all(&folder).unwrap();
            rig.run("plugin.folders", json!({"add": folder.to_string_lossy()}));
        }
        rig.run("options.plugins", json!({"open": true}));
        rig.frames(4);
        let shown = |rig: &crate::rig::Rig, n: usize| {
            let id = format!("plugins.folder.{n}.remove");
            rig.has(&id) && rig.rect("plugins.folders").contains_rect(rig.rect(&id))
        };
        assert!((0..4).all(|n| shown(&rig, n)) && !shown(&rig, 5), "four rows show, the rest scroll");

        // The wheel over the list brings the last ones into sight, and their button drops them.
        let over = rig.rect("plugins.folder.0.remove").center();
        for _ in 0..10 {
            if shown(&rig, 5) {
                break;
            }
            rig.send("ui.scroll", json!({"x": over.x, "y": over.y, "dy": -60.0}));
            rig.frames(4);
        }
        assert!(shown(&rig, 4) && shown(&rig, 5), "the wheel scrolls to the sixth folder");
        rig.click("plugins.folder.5.remove");
        let left = prefs::stored().workspace.plugin_folders;
        assert_eq!(left.len(), 5);
        assert!(!left.iter().any(|f| f.ends_with("f5")), "{left:?}");
        let _ = std::fs::remove_dir_all(dir);
    }
}
