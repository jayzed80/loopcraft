//! The main menu bar: the eight menus of the command catalog, File ▸ Recent, the user's templates
//! under File ▸ New from template, the Add menu's generators, Tools ▸ Scripts and the Help menu's
//! update check and links.

use std::cell::RefCell;
use std::path::Path;

use craft::host::target::Caps;
use craft::ui::contract::{Props as _, Show as _};
use craft::ui::display::Divider;
use craft::ui::menu::{Menu, MenuBar, MenuItem, MenuTitle, MenuTitlePad, MenuTitleRole};
use craft::ui::runtime::commands::CommandRef;
use craft::ui::runtime::env::{Env, with_env};
use craft::ui::runtime::open::{OpenRequest, request_open};
use egui::Ui;
use loopcraft_engine::{COMMANDS, Command, LINKS, Session, prefs};
use loopcraft_project::PluginKind;
use serde_json::json;

use crate::{LoopcraftApp, widgets, workspace};

/// The main menu: each with its title, the first part of its commands' menu paths, and its key.
pub(crate) const MENUS: [(&str, &str); 8] = [
    ("File", "menu.file"),
    ("Edit", "menu.edit"),
    ("Add", "menu.add"),
    ("Patterns", "menu.patterns"),
    ("View", "menu.view"),
    ("Options", "menu.options"),
    ("Tools", "menu.tools"),
    ("Help", "menu.help"),
];

/// What a row that is no catalog command asked for: done once the bar has shown.
enum Chosen {
    /// File ▸ Recent entry `n`, and whether its file is still there.
    Recent(usize, bool),
    /// File ▸ Recent ▸ Clear list.
    ClearRecent,
    /// One of the user's own templates under File ▸ New from template, by the name
    /// `file.templates` lists it under.
    Template(String),
    /// A generator of the Add menu: a new channel playing it.
    Add(PluginKind),
    /// An installed instrument of the Add menu, as `plugin.addInstalled` names it: a new channel
    /// playing it.
    AddInstalled(serde_json::Value),
    /// Recover the chosen number of minutes from the score log.
    ScoreLog(u32),
    /// Tools ▸ Scripts ▸ Open scripts folder.
    ScriptsFolder,
    /// Help ▸ Check for Updates.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    CheckUpdates,
}

/// The main menu bar. A catalog command's row is bound to its command (`menu.<command id>`), a
/// submenu head is `menu.<top>.sub.<name>`, a recent project `menu.file.recent.<n>`, a generator
/// `menu.add.<kind>`, an installed instrument `menu.add.installed.<n>` and a link `menu.<link id>`.
pub(crate) fn menu_bar(app: &mut LoopcraftApp, ui: &mut Ui, dense: bool) {
    let chosen = RefCell::new(Vec::new());
    let files = Env::of(ui).view().shell().caps.contains(Caps::FILE_SYSTEM);
    let letters = !Env::of(ui).view().os().is_mac();
    {
        let (session, chosen) = (&app.session, &chosen);
        let titles = MENUS
            .iter()
            .map(|&(top, key)| {
                MenuTitle::new(top, move |ui: &mut Ui| menu(ui, session, top, key, files, chosen)).automation_key(key).hint(title_hint(top, letters))
            })
            .collect();
        with_env(
            ui,
            |env| {
                let pad = if dense { MenuTitlePad::Dense } else { MenuTitlePad::Compact };
                env.values.set(pad).set(MenuTitleRole::new(craft::ui::style::TypeRole::Body));
            },
            |ui| {
                // In the window on macOS too: LoopCraft puts no menus in the system's menu bar.
                let _ = MenuBar::new("Main menu", titles).in_view(true).show(ui);
            },
        );
    }
    for chosen in chosen.into_inner() {
        apply(app, ui, chosen);
    }
}

/// The hint of the menu titled `top`. `letters`: whether Alt and its first letter open it, which
/// they don't on macOS.
fn title_hint(top: &str, letters: bool) -> String {
    match top.chars().next() {
        Some(letter) if letters => format!("Open the {top} menu; Alt+{letter} opens it from the keyboard"),
        _ => format!("Open the {top} menu; F10 puts the keyboard on the menus"),
    }
}

/// The rows of the menu titled `top` (keyed `key`): its catalog commands in catalog order, the
/// submenus by the middle part of their menu paths, and the rows the menu adds of its own.
fn menu(ui: &mut Ui, session: &Session, top: &str, key: &str, files: bool, chosen: &RefCell<Vec<Chosen>>) {
    let mut subs: Vec<&str> = Vec::new();
    for c in COMMANDS.iter() {
        let Some(rest) = c.menu.strip_prefix(top).and_then(|r| r.strip_prefix('/')) else { continue };
        match rest.split_once('/') {
            None if c.id == "tools.dumpScoreLog" => {
                Menu::submenu_row_keyed(ui, rest, "menu.tools.sub.dumpScoreLog", true, None, |ui, _| {
                    for minutes in loopcraft_engine::recopts::WINDOWS {
                        if MenuItem::new(format!("Last {minutes} minutes")).automation_key(format!("menu.tools.dumpScoreLog.{minutes}")).show(ui).ran {
                            chosen.borrow_mut().push(Chosen::ScoreLog(minutes));
                        }
                    }
                });
            }
            None => {
                command_row(ui, c, rest);
                // What was open before sits right under Open.
                if c.id == "file.open" {
                    recent(ui, session, chosen);
                }
            }
            Some((sub, _)) if !subs.contains(&sub) => {
                subs.push(sub);
                let head = format!("{key}.sub.{}", widgets::menu_id(sub));
                Menu::submenu_row_keyed(ui, sub, head, true, None, |ui, _| {
                    for c in COMMANDS.iter() {
                        let leaf =
                            c.menu.strip_prefix(top).and_then(|r| r.strip_prefix('/')).and_then(|r| r.strip_prefix(sub)).and_then(|r| r.strip_prefix('/'));
                        if let Some(leaf) = leaf {
                            command_row(ui, c, leaf);
                        }
                    }
                    if (top, sub) == ("Tools", "Scripts") {
                        scripts(ui, session, files, chosen);
                    }
                    if (top, sub) == ("File", "New from template") {
                        templates(ui, session, chosen);
                    }
                });
            }
            Some(_) => {}
        }
    }
    match top {
        "Add" => {
            // The picker is in the View menu too: one command, two places.
            if let Some(c) = COMMANDS.iter().find(|c| c.id == "view.pluginPicker") {
                command_row(ui, c, c.label);
            }
            // The instruments, built in and installed, as one list (the menu scrolls when it is
            // taller than the window).
            for kind in loopcraft_engine::workspace::visible_kinds().into_iter().filter(|k| k.is_generator()) {
                if MenuItem::new(workspace::kind_label(kind).into_owned()).automation_key(format!("{key}.{}", kind.id())).show(ui).ran {
                    chosen.borrow_mut().push(Chosen::Add(kind));
                }
            }
            if let Some(plugin) = widgets::installed_instruments(ui, key) {
                chosen.borrow_mut().push(Chosen::AddInstalled(plugin));
            }
        }
        "Help" => {
            #[cfg(not(target_arch = "wasm32"))]
            if MenuItem::new("Check for Updates…").automation_key("menu.help.checkForUpdates").show(ui).ran {
                chosen.borrow_mut().push(Chosen::CheckUpdates);
            }
            for (link, label, url) in LINKS {
                if MenuItem::new(*label).automation_key(format!("menu.{link}")).show(ui).ran {
                    request_open(ui.ctx(), OpenRequest::url(*url, true));
                }
            }
        }
        _ => {}
    }
}

/// A catalog command's row, labelled `label` (the last part of its menu path) and bound to the
/// command: its enabled state, tick and title come from the app's command states.
fn command_row(ui: &mut Ui, c: &'static Command, label: &str) {
    let _ = MenuItem::command(CommandRef::new(c.id)).label(label.to_owned()).automation_key(format!("menu.{}", c.id)).show(ui);
}

/// File ▸ Recent (`menu.file.sub.recent`): the projects last opened or saved, newest first
/// (`menu.file.recent.<n>`) with their folder under the name, or "no longer there" for one whose
/// file is gone, then Clear list (`menu.file.recent.clear`), disabled as "No recent projects".
fn recent(ui: &mut Ui, session: &Session, chosen: &RefCell<Vec<Chosen>>) {
    Menu::submenu_row_keyed(ui, "Recent", "menu.file.sub.recent", true, None, |ui, _| {
        let recent = prefs::recent_projects();
        for (n, path) in recent.iter().enumerate() {
            let file = Path::new(path);
            let there = !session.is_gone(file);
            let name = file.file_name().map_or_else(|| path.clone(), |name| name.to_string_lossy().into_owned());
            let detail =
                if there { file.parent().map_or_else(String::new, |folder| folder.to_string_lossy().into_owned()) } else { "no longer there".to_owned() };
            if MenuItem::new(name).detail(detail).automation_key(format!("menu.file.recent.{n}")).show(ui).ran {
                chosen.borrow_mut().push(Chosen::Recent(n, there));
            }
        }
        if !recent.is_empty() {
            let _ = Divider::horizontal().show(ui);
        }
        let clear = if recent.is_empty() { "No recent projects" } else { "Clear list" };
        if MenuItem::new(clear).enabled(!recent.is_empty()).automation_key("menu.file.recent.clear").show(ui).ran {
            chosen.borrow_mut().push(Chosen::ClearRecent);
        }
    });
}

/// Tools ▸ Scripts, below its commands: the user's scripts (`menu.scripts.run.<name>`), each bound
/// to its command, so that it shows the script's key and runs as that key does; and, where there is
/// a file system to show, the folder they are kept in (`menu.scripts.folder`).
fn scripts(ui: &mut Ui, session: &Session, files: bool, chosen: &RefCell<Vec<Chosen>>) {
    let names = widgets::listed_once(ui, "menu.scripts", || loopcraft_engine::scripts::names(session.viewer()));
    if !names.is_empty() {
        let _ = Divider::horizontal().show(ui);
    }
    for name in names {
        let _ = MenuItem::command(crate::scripts::command(&name)).label(name.clone()).automation_key(format!("menu.scripts.run.{name}")).show(ui);
    }
    if files {
        let _ = Divider::horizontal().show(ui);
        if MenuItem::new("Open scripts folder").automation_key("menu.scripts.folder").show(ui).ran {
            chosen.borrow_mut().push(Chosen::ScriptsFolder);
        }
    }
}

/// File ▸ New from template, below the starters: the user's own templates, read from the templates
/// folder while the submenu is open, in the order `file.templates` lists them
/// (`menu.file.template.<n>`). However many there are, the submenu scrolls inside the window.
fn templates(ui: &mut Ui, session: &Session, chosen: &RefCell<Vec<Chosen>>) {
    let yours = widgets::listed_once(ui, "menu.file.template", || loopcraft_engine::bounce::templates(session.viewer()));
    if !yours.is_empty() {
        let _ = Divider::horizontal().show(ui);
    }
    for (n, name) in yours.into_iter().enumerate() {
        if MenuItem::new(name.clone()).automation_key(format!("menu.file.template.{n}")).show(ui).ran {
            chosen.borrow_mut().push(Chosen::Template(name));
        }
    }
}

/// Does what a row asked for.
fn apply(app: &mut LoopcraftApp, ui: &Ui, chosen: Chosen) {
    match chosen {
        // Opening one throws the open project away: unsaved work is asked about first.
        Chosen::Recent(index, true) => app.invoke_with("file.recent", json!({"index": index})),
        // One that is gone is taken off the list, and the hint bar says so.
        Chosen::Recent(index, false) => drop(app.exec("file.recent", json!({"index": index}))),
        Chosen::ClearRecent => drop(app.exec("file.recent", json!({"clear": true}))),
        // It replaces the open project, so unsaved work is asked about first. `own` opens the
        // user's file of exactly that name, even one called basic or empty as a starter is.
        Chosen::Template(name) => app.invoke_with("file.newFromTemplate", json!({"template": name, "own": true})),
        Chosen::Add(kind) => drop(app.exec("channel.add", json!({"kind": kind.id()}))),
        Chosen::AddInstalled(plugin) => drop(app.exec("plugin.addInstalled", json!({"plugin": plugin}))),
        Chosen::ScoreLog(minutes) => app.invoke_with("tools.dumpScoreLog", json!({"minutes": minutes, "seconds": app.now})),
        Chosen::ScriptsFolder => match loopcraft_engine::scripts::folder()
            .map_err(|e| e.to_string())
            // (An agent opens the folder if it is there.)
            .and_then(
                |folder| if app.session.grants().is_some() { Ok(folder) } else { std::fs::create_dir_all(&folder).map(|()| folder).map_err(|e| e.to_string()) },
            ) {
            Ok(folder) => crate::jobs::reveal(app, ui, &folder),
            Err(why) => app.status = why,
        },
        Chosen::CheckUpdates => {
            #[cfg(not(target_arch = "wasm32"))]
            app.updates.check_now();
        }
    }
}
