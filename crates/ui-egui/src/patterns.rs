//! The pattern selector's list: a row per pattern (`pattern.picker.<n>`) with its colour. A click
//! selects, a drag puts the pattern in another place, and a right-click opens the row's menu
//! (`pattern.picker.menu.<item>`, as `mergeWithNext`): rename, colour, clone, move, merge, split and delete.

use std::borrow::Cow;

use craft::behavior::{DisplayOrder, EditEvent, ItemSource, Selection, SelectionChange};
use craft::ui::contract::{
    ActivateOn, Bind, CollectionEvent, Props as _, ReorderRule, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, Trigger,
};
use craft::ui::list::List;
use craft::ui::menu::{Menu, MenuItem};
use craft::ui::popover::PopupList;
use craft::ui::runtime::overlay;
use egui::{Response, Ui};
use loopcraft_project::Rgb;
use serde_json::{Value, json};

use crate::{LoopcraftApp, widgets};

const MENU: &str = "pattern.picker.menu";
/// The entries of a row's menu that run a command on its pattern: label (its item id is that in
/// camel case, as in every menu) and command.
const ITEMS: [(&str, &str); 6] = [
    ("Clone", "pattern.clone"),
    ("Move up", "pattern.moveUp"),
    ("Move down", "pattern.moveDown"),
    ("Merge with next", "pattern.merge"),
    ("Split by channel", "pattern.splitByChannel"),
    ("Delete", "pattern.remove"),
];

/// What the list asked for in a pass; it runs once the popup has shown, where the app is free.
enum Pick {
    Find(&'static str),
    /// A command and its parameters.
    Run(&'static str, Value),
    /// The rename prompt for the pattern.
    Rename(usize),
}

/// The patterns in the project's order, keyed by their place.
struct Names<'a>(&'a [String]);

impl DisplayOrder<usize> for Names<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.0.get(at).map(|name| Cow::Borrowed(name.as_str()))
    }
}

impl ItemSource<usize> for Names<'_> {}

/// The list that drops down from the selector's button `opener`, and the menu of the row
/// right-clicked in it. The popup keeps its own open state; a click on the opener opens it.
pub fn picker(app: &mut LoopcraftApp, ui: &mut Ui, opener: &Response) {
    let patterns = &app.session.project.patterns;
    let names: Vec<String> = patterns.iter().map(|pattern| pattern.name.clone()).collect();
    let colors: Vec<Rgb> = patterns.iter().map(|pattern| pattern.color).collect();
    let current = app.session.pattern;
    let list = opener.id.with("pattern.picker.list");
    let shown = PopupList::new("Patterns", Bind::kept()).overlay(|overlay| overlay.opened_by(opener, Trigger::Click)).list(list).show(ui, |ui, _| {
        for (label, command) in [("Find next empty", "pattern.nextEmpty"), ("Find next empty (no naming)", "pattern.nextEmptyNoName")] {
            if MenuItem::new(label).automation_key(format!("pattern.picker.{}", widgets::menu_id(label))).show(ui).ran {
                return Some((Pick::Find(command), true));
            }
        }
        craft::ui::display::Divider::horizontal().show(ui);
        let rows = List::<usize>::new("Patterns")
            .id(list)
            .select(SelectMode::Single)
            .activate(ActivateOn::Click)
            .reorder(ReorderRule::new().onto_row())
            .selection(Bind::given(Selection::single(current)));
        // Start a long list at the current pattern and its neighbours. Reveal only on
        // opening so the keyboard and wheel can then move away from the selection.
        let opening = overlay::drawing_parent(ui.ctx()).is_some_and(|id| overlay::opening(ui.ctx(), id));
        let rows = if opening { rows.reveal(current).center_reveal(true) } else { rows };
        let out = rows.show_items(ui, &Names(&names), &mut |key, _| {
            let name = names.get(*key).map_or("", String::as_str);
            let color = colors.get(*key).copied().unwrap_or_default();
            crate::project_picker::picker_row(name.to_owned(), color).automation_key(format!("pattern.picker.{key}"))
        });
        // One choice in a pass: a click both selects and activates the same row.
        let mut pick = None;
        for event in &out.events {
            let chosen = match event {
                CollectionEvent::Activate(at) | CollectionEvent::Picked { key: at, .. } => Some(*at),
                CollectionEvent::Selection { change, .. } => match change {
                    SelectionChange::Set(keys) => keys.last().copied(),
                    SelectionChange::Toggle(at) => Some(*at),
                    // The current pattern stays: a project always has one.
                    SelectionChange::Clear => None,
                    _ => None,
                },
                // Only the drop moves the pattern; the proposals of a running drag only draw the insertion line.
                CollectionEvent::Reorder(EditEvent::Commit { after: moved, .. } | EditEvent::Set { after: moved, .. }) => {
                    pick = Some(Pick::Run("pattern.move", json!({"pattern": moved.key, "to": moved.to})));
                    None
                }
                _ => None,
            };
            if let Some(at) = chosen {
                pick = Some(Pick::Run("pattern.select", json!({"pattern": at})));
            }
        }
        if let Some(at) = out.menu.as_ref().map(|request| request.key) {
            let name = names.get(at).map_or("", String::as_str);
            let color = colors.get(at).copied().unwrap_or_default();
            if let Some(asked) = row_menu(ui, &out.response, at, name, color, names.len().saturating_sub(1)) {
                return Some((asked, true));
            }
        }
        pick.map(|pick| (pick, false))
    });
    let picked = shown.inner.flatten();
    // A pick from a row's menu runs a command, which closes the list with it, as a pick of a row does.
    if picked.as_ref().is_some_and(|(_, from_menu)| *from_menu) {
        overlay::close_popups(ui.ctx());
    }
    match picked.map(|(pick, _)| pick) {
        Some(Pick::Find(command)) => app.invoke(command),
        Some(Pick::Rename(at)) => {
            let name = app.session.project.patterns.get(at).map(|pattern| pattern.name.clone()).unwrap_or_default();
            app.ask("Rename pattern", &name, "pattern.set", json!({"pattern": at}));
        }
        Some(Pick::Run(command, params)) => drop(app.exec(command, params)),
        None => {}
    }
}

/// The menu of row `at` (named `name`, coloured `color`; `last` is the last row's place), hung
/// from the list's response `list`: what its picked entry asks for.
fn row_menu(ui: &mut Ui, list: &Response, at: usize, name: &str, color: Rgb, last: usize) -> Option<Pick> {
    Menu::context(name.to_owned(), list)
        .show(ui, |ui, _| {
            MenuItem::heading(name.to_owned()).show(ui);
            let mut pick = None;
            if MenuItem::new("Rename…").automation_key(format!("{MENU}.rename")).show(ui).ran {
                pick = Some(Pick::Rename(at));
            }
            if let Some(color) = widgets::color_menu(ui, MENU, color) {
                pick = Some(Pick::Run("pattern.set", json!({"pattern": at, "color": color})));
            }
            for (label, command) in ITEMS {
                let possible = match command {
                    "pattern.moveUp" => at > 0,
                    "pattern.moveDown" | "pattern.merge" => at < last,
                    _ => true,
                };
                let item = MenuItem::new(label).automation_key(format!("{MENU}.{}", widgets::menu_id(label))).enabled(possible).show(ui);
                if item.ran {
                    pick = Some(Pick::Run(command, json!({"pattern": at})));
                }
            }
            pick
        })
        .inner
        .flatten()
}
