//! The workspace panels and floating groups, through the framework dock.
//!
//! The saved view stays the engine's (`view.layout`, the open flags, `view.floating`, `view.frames`):
//! the desk builds the framework workspace from it, brings the workspace in line with it each
//! pass (a command that opened, closed, floated or docked a window shows), and writes back what
//! the user changed through the dock. The plugin editors are floating groups, one per entry of
//! `LoopcraftApp::plugin_windows`. The tool, settings and workspace windows are not dock groups:
//! they are hosted by `pickers.rs` and `workspace.rs`.

use std::sync::{Arc, Weak};

use craft::audio::ui::step_lane::StepLane;
use craft::behavior::Axis;
use craft::behavior::dock::{Action, Column, DockEdge, DockPlacement, DockSide, Group, Layout as DockLayout, Node, Permissions, SplitSize, Target, Workspace};
use craft::ui::bars::{Bar, BarKind};
use craft::ui::contract::{Bind, BodyCx, MemoProps, MemoView, Pad, PlainData, Props as _, ShowContainer as _, SizeLimits, Tracked};
use craft::ui::docking::{DividerKind, DockConfig, DockPanels, HeaderPlace, PanelSpec, PanelSpecs, SourceKind};
use craft::ui::layout_components::Stack;
use craft::ui::patterns::dock::DockArea;
use craft::ui::runtime::egui::areas::{FloatingWindow, floating_front_to_back};
use craft::ui::runtime::env::Env;
use craft::ui::style::{StyleCx, SurfaceKind};
use egui::{Rect, Ui, vec2};
use loopcraft_engine::views::{Arrange, Floating, Frame, Frames, Layout};

use crate::widgets::{built_apart, shown_apart};
use crate::{LoopcraftApp, Panel, browser, mixer, piano, playlist, plugin, rack, theme, workspace};

/// The share of the split beside the browser's dock, which the dock does not read (it is laid out
/// from its columns' widths): the value the framework's own new docks carry.
const DOCK_SHARE: f32 = 0.25;
/// The rack-and-mixer column's width until it is dragged: the rack's steps and its edges.
const SIDE_WIDTH: f32 = 532.0;
/// The least the rack-and-mixer column narrows to.
const SIDE_LEAST: f32 = 260.0;
/// A newly floated rack needs space for the channel controls and at least four steps, as in
/// production. Its tools have a row of their own below the title bar.
const RACK_WINDOW_LEAST: egui::Vec2 = vec2(352.0, 180.0);
/// The least the playlist and piano roll keep beside the rack-and-mixer column.
const LEFT_RESERVE: f32 = 320.0;
/// Leave space for the mixer even when the rack needs to scroll.
const MAX_RACK_SHARE: f32 = 0.55;
/// The most of a crowded header the panel's own tools take; the tabs keep the rest.
const TOOLS_SHARE: f32 = 0.7;
/// The workspace production placed the windows' first places in: a 1920 by 1080 app window's.
const HOME_ROOM: egui::Vec2 = vec2(1711.0, 997.0);
/// Production’s initial floating playlist size in the home workspace.
const PLAYLIST_HOME_SIZE: egui::Vec2 = vec2(1126.0, 378.0);
/// Production’s initial floating mixer size in the home workspace.
const MIXER_HOME_SIZE: egui::Vec2 = vec2(1552.0, 435.0);
/// Production’s initial floating roll size in the home workspace.
const ROLL_HOME_SIZE: egui::Vec2 = vec2(1000.0, 640.0);
/// Production’s initial floating rack size in the home workspace.
const RACK_HOME_SIZE: egui::Vec2 = vec2(580.0, 290.0);
/// How far each next plugin editor opens down and right of the one before.
const EDITOR_STEP: f32 = 24.0;
/// How far up and left of the workspace's centre the first plugin editor's corner is (production's).
const EDITOR_CENTRE: egui::Vec2 = vec2(220.0, 150.0);

/// Where the panels sit: the framework workspace over the app's panels, the spec model the dock
/// reads, and what this pass learned of the floating windows.
#[derive(Default)]
pub(crate) struct Desk {
    /// The project last shown and its edit revision. A project replaced without a new revision moves `generation`;
    /// an edit does not, so a panel can tell from its own revision whether the edit concerns it.
    project: Weak<loopcraft_project::Project>,
    revision: u64,
    generation: u64,
    controls: ControlSource,
    #[cfg(test)]
    rack_runs: usize,
    #[cfg(test)]
    mixer_runs: usize,
    workspace: Arc<Workspace<Panel>>,
    specs: Tracked<Specs>,
    /// The layout the arrangement was built for: another one rebuilds it.
    layout: Layout,
    /// The workspace room of this pass's `show`, which `settle` writes the frames back from; `None`
    /// before the first `show`.
    room: Option<Rect>,
    /// Last share assigned by the initial tiled layout. A user resize takes precedence.
    rack_share: Option<f32>,
    /// The browser's docked column as it last showed; `None` while it floats, is closed, or before it shows.
    browser_column: Option<Rect>,
    /// The floating window in front as this pass's report gave it; `None` before `settle`.
    front_window: Option<FloatingWindow>,
    /// The panel of the floating window in front; `None` before `settle`, or with no group in front.
    front: Option<Panel>,
    /// The windows asked for since the last pass (`show_window`, a window key), resolved in the next `show`.
    asked: Vec<Panel>,
    /// Explicit navigation always shows its destination, even when it is already in front.
    reveal: Option<Panel>,
    /// The floating windows asked for as this pass began, which `settle` brings forward or hides.
    toggled: Vec<Panel>,
    /// The covered window a request brings to the front. Only the report taken after the dock has
    /// shown tells covered from in front, so the area raises it in the pass after, which the pass
    /// that found it requests at once (`DockArea::raise`).
    raise: Option<Panel>,
    /// Where each plugin editor's body last showed: a window that fits its content has no size of its own in the
    /// layout, so View ▸ Align all channel editors measures the editors by their bodies.
    editor_bodies: Vec<(Panel, Rect)>,
    /// Painted window extents by dock anchor, including auto-sized editors and minimized titles.
    frames: Vec<(Panel, Rect)>,
}

/// The rack and mixer do not display clip positions. The last project they were shown, and
/// the one a verified clip move left, tell a move that changed nothing they show from a
/// replacement or an intervening edit, which moves `Desk::generation`.
#[derive(Default)]
struct ControlSource {
    project: Weak<loopcraft_project::Project>,
    revision: u64,
    /// How many steps could be redone then: an undo is a change that adds one.
    redo: usize,
}

impl ControlSource {
    fn matches(&self, project: &Arc<loopcraft_project::Project>, revision: u64) -> bool {
        self.revision == revision && self.project.ptr_eq(&Arc::downgrade(project))
    }
}

impl Desk {
    /// Follows the session's project. Taking an edit back moves `generation` unless a panel's own
    /// revision announces it, so that both panels run again, as a clip move's undo changes
    /// nothing they would show by themselves.
    fn observe_controls(&mut self, session: &loopcraft_engine::Session) {
        if !self.controls.matches(&session.project, session.revision) {
            let redo = session.history().1.len();
            if redo > self.controls.redo && session.rack_revision != session.revision && session.mixer_revision != session.revision {
                self.generation = self.generation.wrapping_add(1);
            }
            self.controls = ControlSource { project: Arc::downgrade(&session.project), revision: session.revision, redo };
        }
    }

    /// Only the local move command can advance the panels' source without
    /// advancing their generation. A replacement, undo or intervening edit
    /// breaks the chain even if the new project has the same revision.
    pub(super) fn moved_clips(&mut self, before: &Arc<loopcraft_project::Project>, revision: u64, session: &loopcraft_engine::Session) {
        let after = &session.project;
        if self.controls.matches(before, revision)
            && revision.checked_add(1) == Some(session.revision)
            // Command finalization can also prune notes and assign plug-in identities.
            && before.channels == after.channels
            && before.patterns == after.patterns
            && before.mixer == after.mixer
            && loopcraft_project::same_effects(before, after)
        {
            self.controls = ControlSource { project: Arc::downgrade(after), revision: session.revision, redo: session.history().1.len() };
        } else {
            self.generation = self.generation.wrapping_add(1);
        }
    }

    /// Distinguish two songs with the same session revision when replaying part of a panel.
    pub(super) fn project_generation(&self) -> u64 {
        self.generation
    }

    /// The desk of a saved view: every open panel docked in the view's layout. The floating
    /// windows float in the first pass, where the workspace rect their first places come from is known.
    pub(crate) fn from_view(view: &loopcraft_engine::View) -> Desk {
        let layout = view.layout;
        let mut floating = view.floating;
        let mut view = view.clone();
        let mut open = |panel: Panel| open_field(panel).is_some_and(|field| *field(&mut view));
        let body = match layout {
            Layout::Tiled => tiled(&mut open),
            Layout::Windows => {
                let shown: Vec<Panel> = [Panel::Playlist, Panel::Mixer, Panel::PianoRoll, Panel::Rack].into_iter().filter(|panel| open(*panel)).collect();
                // The original windows draw back to front. Show the last maximised panel
                // behind the floating windows that follow_view will lift out of the group.
                let front = shown.iter().rposition(|panel| floating_field(*panel).is_some_and(|field| !*field(&mut floating))).unwrap_or(0);
                (!shown.is_empty()).then(|| Node::tabs(shown, front))
            }
        };
        // The browser's column takes the theme's dock column width until it is dragged.
        let root = if open(Panel::Browser) {
            let column = Column::new(vec![Group::new(vec![Panel::Browser], 0)]);
            let dock = Node::dock(DockEdge::Start, vec![column]);
            Some(match body {
                Some(body) => Node::split(Axis::X, SplitSize::Ratio(DOCK_SHARE), dock, body),
                None => dock,
            })
        } else {
            body
        };
        let rack_share = (layout == Layout::Tiled).then_some(MAX_RACK_SHARE);
        Desk { workspace: Arc::new(Workspace::new(DockLayout::new(root, Vec::new()))), layout, rack_share, ..Desk::default() }
    }

    /// Keep new channels in view while the original splitter is still in use. Only
    /// the original right-hand column with the rack directly above the mixer qualifies.
    fn fit_rack(&mut self, ui: &Ui, rows: usize, graph: bool) {
        let Some(previous) = self.rack_share else { return };
        let env = Env::of(ui);
        let style = StyleCx::of_env(ui.ctx(), &env);
        let row = style.tokens.size.control.md;
        // The scrolling body must clear the fixed footer's row gap even with the graph closed.
        let gaps = &style.tokens.space.gap;
        let extra = if graph { StepLane::GRAPH_ROWS * row + 2.0 * gaps.stack } else { gaps.row };
        let between = rows.saturating_sub(1) as f32 * rack::ROW_GAP.points(ui);
        let wanted = (rows as f32 + 2.0) * row + between + 2.0 * (gaps.section + craft::ui::contract::pad_of(style.tokens, rack::ROW_INSET)) + extra;
        let share = (wanted / ui.max_rect().height().max(1.0)).min(MAX_RACK_SHARE);
        if share == previous {
            return;
        }
        let Some(mut node) = self.workspace.layout().root.as_ref() else { return };
        let mut depth = 0;
        while let Node::Split { axis: Axis::X, second, .. } = node {
            depth += 1;
            node = second;
        }
        let Node::Split { axis: Axis::Y, size, first, second, .. } = node else { return };
        if *size != SplitSize::Ratio(previous)
            || !matches!(first.as_ref(), Node::Tabs { panels, .. } if panels == &[Panel::Rack])
            || !matches!(second.as_ref(), Node::Tabs { panels, .. } if panels == &[Panel::Mixer])
        {
            self.rack_share = None;
            return;
        }
        self.apply([Action::resize_split(vec![true; depth], SplitSize::Ratio(share))]);
        self.rack_share = Some(share);
    }

    /// Shows the dock in `ui`'s room, over the desk's backdrop: the panels, the floating windows
    /// (read from and written back to the view), the closed and docked windows asked for, and the
    /// editors' alignment. What needs the pass's report of the floating windows waits for `settle`.
    pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut Ui) {
        let room = ui.max_rect();
        workspace::desk(ui, room);
        if app.session.view.layout != app.desk.layout {
            let fresh = Desk::from_view(&app.session.view);
            Arc::make_mut(&mut app.desk.workspace).replace(Arc::unwrap_or_clone(fresh.workspace));
            app.desk.layout = fresh.layout;
            app.desk.rack_share = fresh.rack_share;
        }
        app.desk.fit_rack(ui, rack::shown_count(&app.session), app.rack_graph);
        app.piano.grid_bounds = None;
        app.desk.room = Some(room);
        app.desk.front = None;
        app.desk.front_window = None;
        // A window asked for that was closed as the pass began opens in this pass, and an open docked one
        // shows its tab; an open floating one is brought forward or hidden in `settle`, once this pass's
        // report says whether it is in front.
        let (toggled, opened): (Vec<Panel>, Vec<Panel>) = std::mem::take(&mut app.desk.asked).into_iter().partition(|panel| app.desk.is_open(*panel));
        let (floating, docked): (Vec<Panel>, Vec<Panel>) = toggled.into_iter().partition(|panel| app.desk.is_floating(*panel));
        // In the windows layout a docked window asked for also waits for the report: a floating
        // window in front of it hides (`settle`).
        let covered = if app.desk.layout == Layout::Windows { docked.clone() } else { Vec::new() };
        app.desk.toggled = floating.into_iter().chain(covered).collect();
        follow_view(app, room);
        let before = states(&app.desk.workspace);
        let opened_before: Vec<Panel> = app.desk.workspace.layout().panels().into_iter().copied().collect();
        for panel in &opened {
            app.desk.open(*panel, room);
        }
        // Each opened window shows its tab, in front of the floating windows as a window opened in the pass
        // does; an open docked one shows its tab and needs no raise.
        app.desk.apply(opened.iter().chain(&docked).map(|panel| Action::activate(*panel)));

        if let Some(panel) = app.desk.reveal.take() {
            if app.desk.is_floating(panel) {
                app.desk.apply([Action::set_minimized(panel, false)]);
                app.desk.raise = Some(panel);
            }
            app.desk.apply([Action::activate(panel)]);
        }

        let titles = titles(app);
        // As in the original desk, a docked browser leaves at least half the workspace to the other panels.
        let browser_limit = (!app.desk.is_floating(Panel::Browser)).then_some(room.width() * 0.5);
        let compact = app.desk.compact_widths(ui, room.width());
        if app.desk.specs.titles != titles || app.desk.specs.browser_limit != browser_limit || app.desk.specs.compact != compact {
            app.desk.specs.edit(|specs| {
                specs.titles = titles;
                specs.browser_limit = browser_limit;
                specs.compact = compact;
            });
        }

        // The bodies read the desk as the pass began; the area writes its copy, which comes back after it. The spec
        // model moves out for the call and back after it, so its revision stays (a clone is a new revision).
        let project = Arc::downgrade(&app.session.project);
        if !app.desk.project.ptr_eq(&project) {
            if app.desk.revision == app.session.revision {
                app.desk.generation = app.desk.generation.wrapping_add(1);
            }
            (app.desk.project, app.desk.revision) = (project, app.session.revision);
        }
        let mut shown = Arc::clone(&app.desk.workspace);
        let specs = std::mem::take(&mut app.desk.specs);
        let raise = app.desk.raise.take();
        let windows = app.desk.layout == Layout::Windows;
        let output = {
            let mut bodies = Bodies { app: &mut *app, browser_back: None };
            // Every window has its panel menu (undock or dock, close), as every production window had its float and
            // close buttons. In the Windows layout a window's menu also minimizes it to its title bar, as production's
            // windows did there (and only there).
            // Dragging a title moves the window. Double-clicking returns its panel to the workspace.
            // Each panel's header is its bold title, with no tab strip, and a window of one panel is one
            // title band with its title centred, as production's were.
            let config =
                DockConfig::default().panel_menu_always(true).group_order_items(windows).title_bar_docks(false).title_double_docks(true).titled_headers(true);
            // The dock's own surfaces are the title bars; the bodies come back to the theme's own (`Bodies::body`).
            built_apart(|| Stack::new().fill().theme(theme::Part::TitleBar.scope(ui))).show(ui, |ui, _| {
                let area = DockArea::new("Workspace", Bind::bound(&mut shown), &specs, &mut bodies, config.clone());
                if let Some(panel) = raise { area.raise(panel) } else { area }.show(ui)
            })
        };
        let Some(output) = output.inner else { return };
        app.desk.frames.clear();
        for source in &output.sources {
            if source.viewport == ui.ctx().viewport_id()
                && let SourceKind::WindowGrip(anchor) | SourceKind::WindowResize(anchor, _) = source.kind
            {
                if let Some((_, rect)) = app.desk.frames.iter_mut().find(|(panel, _)| *panel == anchor) {
                    *rect = rect.union(source.rect);
                } else {
                    app.desk.frames.push((anchor, source.rect));
                }
            }
        }
        app.desk.workspace = shown;
        app.desk.specs = specs;
        app.desk.apply(output.requested);
        if app.session.view.tools.arrange == Some(Arrange::AlignEditors) {
            app.session.view.tools.arrange = None;
            let env = Env::of(ui);
            let gap = StyleCx::of_env(ui.ctx(), &env).tokens.space.gap.section;
            align_editors(app, room, gap);
        }
        write_back(app, &before, &opened_before, room);
    }

    /// Resolves what needs this pass's report of the floating windows, front first (sh.F19): the hub
    /// calls it once every floating window of the pass (dock groups, tool windows, dialogs) has shown.
    /// An asked floating window in front hides and a covered one comes forward; Escape that nothing
    /// took closes the window in front; View ▸ Close all unfocused windows keeps only the one in front.
    pub(crate) fn settle(app: &mut LoopcraftApp, ui: &mut Ui) {
        // Before the dock first showed there is no floating window to settle.
        let Some(room) = app.desk.room else { return };
        let report = floating_front_to_back(ui.ctx());
        app.piano.visible_offset = app.piano.grid_bounds.and_then(|grid| {
            let clip = grid.intersect(app.piano.grid_clip).intersect(ui.ctx().content_rect());
            app.desk.first_exposed(clip, &report).map(|x| x - grid.left())
        });
        let before = states(&app.desk.workspace);
        let opened_before: Vec<Panel> = app.desk.workspace.layout().panels().into_iter().copied().collect();
        let front = app.desk.front_of(&report);
        for panel in std::mem::take(&mut app.desk.toggled) {
            if !app.desk.is_open(panel) {
                continue;
            }
            // A docked window that a floating one covers: the floating window in front hides, and
            // the docked one, its tab shown in `show`, is what the user sees.
            if !app.desk.is_floating(panel) {
                if let Some(cover) = front.filter(|cover| *cover != panel) {
                    app.desk.apply([Action::close(cover)]);
                }
                continue;
            }
            if front == Some(panel) {
                app.desk.apply([Action::close(panel)]);
            } else {
                app.desk.apply([Action::activate(panel)]);
                if app.desk.is_floating(panel) {
                    app.desk.raise = Some(panel);
                    ui.ctx().request_repaint();
                }
            }
        }
        app.desk.front_window = report.first().copied();
        app.desk.front = app.desk.front_of(&report);
        // The window's Escape that no component took (the key stage keeps Escape out of the leftover events: it
        // is the window's Cancel intent, which a focused button lends too). egui gives a frame's input to its
        // first pass only, so a second pass of the frame finds no Escape and closes nothing more. Only a
        // plugin editor closes so: the four workspace windows and the browser are editors, not dialogs, and
        // Escape leaves them open, floating or docked, as production's did. An open menu or list has the
        // better claim to the key.
        let editor_in_front = app.desk.front.filter(|front| matches!(front, Panel::Plugin(_)));
        let escape = editor_in_front.is_some()
            && craft::ui::runtime::overlay::open_popups(ui.ctx()).is_empty()
            && craft::ui::runtime::keys::with_window_intents(ui.ctx(), false, |window| window.take(craft::ui::runtime::keys::Intent::Cancel));
        if escape && let Some(front) = editor_in_front {
            app.desk.apply([Action::close_window(front)]);
        }
        if app.session.view.tools.arrange == Some(Arrange::CloseUnfocused) {
            app.session.view.tools.arrange = None;
            let front = app.desk.front_window;
            close_unfocused(app, front);
        }
        if app.desk.reveal.is_some() {
            ui.ctx().request_repaint();
        }
        write_back(app, &before, &opened_before, room);
    }

    /// The control channel's dock methods (`ui.dock.apply`): the framework's method over the desk's
    /// workspace and specs, then what it changed written back to the view as a drag's change is
    /// (`write_back`), so `session.view` stays the one carrier of what floats and is open. `None`
    /// for a method that is not a dock method.
    /// The framework's dock methods are native only (the web build has no control server).
    #[cfg(target_arch = "wasm32")]
    pub(crate) fn dock_method(_: &mut LoopcraftApp, _: &str, _: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        None
    }

    /// See the wasm twin above: on native targets the framework's method runs.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn dock_method(app: &mut LoopcraftApp, method: &str, params: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
        let before = states(&app.desk.workspace);
        let opened_before: Vec<Panel> = app.desk.workspace.layout().panels().into_iter().copied().collect();
        let result = craft::automation::dock::dock_method(Arc::make_mut(&mut app.desk.workspace), &*app.desk.specs, false, method, params)?;
        // Before the dock first shows there is no room to write frames back from; its first pass does.
        if let Some(room) = app.desk.room {
            write_back(app, &before, &opened_before, room);
        }
        Some(result)
    }

    /// The workspace the windows over the desk open in, as production's was: this pass's room
    /// beside the browser's docked column (all of it with the browser closed or floating); `None`
    /// before the dock first shows.
    pub(crate) fn home(&self) -> Option<Rect> {
        self.room.map(|room| home_room(self, room))
    }

    /// Craft reserves the editors' minimums before sizing the browser dock. Its column still
    /// draws at its own minimum, so a narrow web view must budget all columns together.
    fn compact_widths(&self, ui: &Ui, width: f32) -> Vec<(Panel, f32)> {
        let Some(Node::Split { axis: Axis::X, first, second, .. }) = self.workspace.layout().root.as_ref() else {
            return Vec::new();
        };
        let env = Env::of(ui);
        let gap = env.tokens.size.pane.gap;
        let docked = |panel| self.is_open(panel) && !self.is_floating(panel);
        if width >= browser::LEAST_WIDTH + LEFT_RESERVE + SIDE_LEAST + 2.0 * gap || !matches!(first.as_ref(), Node::Dock { .. }) || !docked(Panel::Browser) {
            return Vec::new();
        }
        let split = matches!(second.as_ref(), Node::Split { axis: Axis::X, .. });
        let available = (width - if split { 2.0 * gap } else { gap }).max(0.0);
        let normal = if split {
            LEFT_RESERVE + SIDE_LEAST
        } else if docked(Panel::Playlist) || docked(Panel::PianoRoll) {
            LEFT_RESERVE
        } else {
            SIDE_LEAST
        };
        if available >= browser::LEAST_WIDTH + normal {
            return Vec::new();
        }
        let browser = (available * DOCK_SHARE).min(browser::LEAST_WIDTH);
        let editors = available - browser;
        // Keep the compact rack's filter, swing, length and graph on one line when possible.
        let tools = 8.0 * env.tokens.size.control.md + env.tokens.space.gap.row;
        let side = if split { (editors * SIDE_LEAST / normal).max(tools.min(editors - browser)).min(SIDE_LEAST) } else { editors.min(SIDE_LEAST) };
        let main = if split { editors - side } else { editors.min(LEFT_RESERVE) };
        let mut widths = vec![(Panel::Browser, browser)];
        for panel in [Panel::Playlist, Panel::PianoRoll, Panel::Rack, Panel::Mixer] {
            if docked(panel) {
                widths.push((panel, if matches!(panel, Panel::Rack | Panel::Mixer) { side } else { main }));
            }
        }
        widths
    }

    /// Whether `panel` is open, docked or floating.
    pub(crate) fn is_open(&self, panel: Panel) -> bool {
        self.workspace.layout().contains(&panel)
    }

    /// Whether `panel` is a docked tab that another tab of its group covers: a window key brings it forward.
    pub(crate) fn behind_tab(&self, panel: Panel) -> bool {
        self.workspace.layout().root.as_ref().is_some_and(|root| tab_behind(root, panel))
    }

    /// A playlist double click opens the editor. Only the window key toggles it.
    pub(crate) fn reveal(&mut self, panel: Panel) {
        self.reveal = Some(panel);
    }

    #[cfg(test)]
    pub(crate) fn place_floating(&mut self, panel: Panel, rect: Rect) {
        let action = if self.is_floating(panel) { Action::move_floating(panel, rect) } else { Action::move_panel(panel, Target::float(rect)) };
        self.apply([action]);
    }

    pub(crate) fn floating_bounds(&self, panel: Panel) -> Option<Rect> {
        let window = self.workspace.layout().floating.iter().find(|window| window.contains(&panel))?;
        let anchor = window.panels().next()?;
        let &(_, frame) = self.frames.iter().find(|(key, _)| key == anchor)?;
        // An auto-sized editor has a title grip but no resize grips. Include its
        // measured content and the frame inset, unless only the title is shown.
        if matches!(panel, Panel::Plugin(_))
            && !window.groups().iter().any(|group| group.minimized && group.panels.contains(&panel))
            && let Some((_, body)) = self.editor_bodies.iter().find(|(shown, _)| *shown == panel)
        {
            let inset = (body.left() - frame.left()).max(0.0);
            return Some(frame.union(body.expand(inset)));
        }
        Some(frame)
    }

    /// Mask out the workspace windows above the roll. Even a thin exposed strip
    /// above or below an editor can keep the first bar visible.
    fn first_exposed(&self, grid: Rect, report: &[FloatingWindow]) -> Option<f32> {
        if !grid.is_positive() {
            return None;
        }
        let mut visible = vec![grid];
        for panel in report.iter().filter_map(|window| self.floating_panel(*window)) {
            if self.workspace.layout().floating.iter().any(|w| w.contains(&panel) && w.contains(&Panel::PianoRoll)) {
                break;
            }
            let Some(cover) = self.floating_bounds(panel) else { continue };
            let mut next = Vec::new();
            for rect in visible {
                let overlap = rect.intersect(cover);
                if overlap.is_positive() {
                    let middle = rect.with_min_x(overlap.left()).with_max_x(overlap.right());
                    next.extend(
                        [
                            rect.with_max_x(overlap.left()),
                            rect.with_min_x(overlap.right()),
                            middle.with_max_y(overlap.top()),
                            middle.with_min_y(overlap.bottom()),
                        ]
                        .into_iter()
                        .filter(Rect::is_positive),
                    );
                } else {
                    next.push(rect);
                }
            }
            visible = next;
        }
        visible.iter().map(Rect::left).reduce(f32::min)
    }

    /// Whether `panel` floats in a window of its own.
    pub(crate) fn is_floating(&self, panel: Panel) -> bool {
        floats(self.workspace.layout(), panel)
    }

    /// The panel of the floating window in front, from this pass's report of the floating windows
    /// front to back; `None` before `settle` in the pass, or with no dock group in front.
    pub(crate) fn front(&self) -> Option<Panel> {
        self.front
    }

    /// The floating window in front (a dock group, a tool window or a dialog), the first of this
    /// pass's report; `None` before `settle` in the pass, or with no floating window.
    #[cfg(test)]
    pub(crate) fn front_window(&self) -> Option<FloatingWindow> {
        self.front_window
    }

    /// Asks for `panel`'s window, as a window key does; the next pass resolves it. A closed panel
    /// opens where it was (or in its place in the layout) with its tab picked, in front; a docked
    /// one shows its tab; a floating one comes forward when it is covered and hides when it is
    /// the window in front, by that pass's report (`settle`).
    pub(crate) fn show_window(&mut self, panel: Panel) {
        if !self.asked.contains(&panel) {
            self.asked.push(panel);
        }
    }

    /// Applies `actions` one by one: an action the workspace refuses leaves the others to apply.
    fn apply(&mut self, actions: impl IntoIterator<Item = Action<Panel>>) {
        let workspace = Arc::make_mut(&mut self.workspace);
        for action in actions {
            let _ = workspace.apply(action, false, permissions);
        }
    }

    /// Opens `panel` where it was closed, else in its place in the layout; a plugin editor floats
    /// about the centre of `room`'s workspace, each next one down and right of the one before. An open panel stays where it is.
    fn open(&mut self, panel: Panel, room: Rect) {
        if self.is_open(panel) {
            return;
        }
        let recorded = self.workspace.hidden().iter().any(|(hidden, _)| *hidden == panel);
        let action = match (recorded, self.place(panel)) {
            (false, Some((anchor, placement))) => Action::open_at(panel, anchor, placement),
            _ => Action::open(panel, None),
        };
        self.apply([action]);
        if let Panel::Plugin(_) = panel
            && !self.is_floating(panel)
        {
            // Only the corner matters: the editor's window is its body's size (`PanelSpec::float_fits_content`).
            let n = self.workspace.layout().floating.len() as f32;
            let at = home_room(self, room).center() - EDITOR_CENTRE + vec2(EDITOR_STEP, EDITOR_STEP) * n;
            self.apply([Action::move_panel(panel, Target::float(Rect::from_min_size(at, egui::Vec2::ZERO)))]);
        }
    }

    /// Where `panel` docks in the layout as it stands: beside the first docked panel of its
    /// place in the view's layout. `None` when none of them is docked.
    fn place(&self, panel: Panel) -> Option<(Panel, DockPlacement<Panel>)> {
        use DockSide::{Bottom, End, Start, Top};
        let layout = self.workspace.layout();
        let docked = |other: &Panel| *other != panel && layout.contains(other) && !floats(layout, *other);
        let tab = || DockPlacement::tab(None);
        let candidates: Vec<(Panel, DockPlacement<Panel>)> = match (self.layout, panel) {
            (_, Panel::Plugin(_)) => Vec::new(),
            (_, Panel::Browser) => Panel::ALL.into_iter().map(|other| (other, DockPlacement::Edge(Start))).collect(),
            (Layout::Windows, _) => [Panel::Playlist, Panel::Mixer, Panel::PianoRoll, Panel::Rack].into_iter().map(|other| (other, tab())).collect(),
            (Layout::Tiled, Panel::Playlist) => {
                vec![(Panel::PianoRoll, tab()), (Panel::Rack, DockPlacement::Split(Start)), (Panel::Mixer, DockPlacement::Split(Start))]
            }
            (Layout::Tiled, Panel::PianoRoll) => {
                vec![(Panel::Playlist, tab()), (Panel::Rack, DockPlacement::Split(Start)), (Panel::Mixer, DockPlacement::Split(Start))]
            }
            (Layout::Tiled, Panel::Rack) => {
                vec![(Panel::Mixer, DockPlacement::Split(Top)), (Panel::Playlist, DockPlacement::Split(End)), (Panel::PianoRoll, DockPlacement::Split(End))]
            }
            (Layout::Tiled, Panel::Mixer) => {
                vec![(Panel::Rack, DockPlacement::Split(Bottom)), (Panel::Playlist, DockPlacement::Split(End)), (Panel::PianoRoll, DockPlacement::Split(End))]
            }
        };
        candidates.into_iter().find(|(anchor, _)| docked(anchor))
    }

    /// The panel of the floating window in front among `report`'s, past the groups closed since
    /// it was taken; `None` when a dialog is in front.
    fn front_of(&self, report: &[FloatingWindow]) -> Option<Panel> {
        report
            .iter()
            .find_map(|window| match window {
                FloatingWindow::Group(_) => self.floating_panel(*window).map(Some),
                _ => Some(None),
            })
            .flatten()
    }

    /// The panel whose floating window the report names `window`: the shown panel of its top group.
    fn floating_panel(&self, window: FloatingWindow) -> Option<Panel> {
        self.workspace
            .layout()
            .floating
            .iter()
            .filter_map(|floating| floating.groups().first().and_then(|group| group.active_panel()).copied())
            .find(|panel| DockArea::<Panel>::floating_window(panel) == window)
    }
}

/// The tiled arrangement of the open panels: the playlist and piano roll as tabs on the left, the
/// channel rack over the mixer in a column on the right.
fn tiled(open: &mut impl FnMut(Panel) -> bool) -> Option<Node<Panel>> {
    let main: Vec<Panel> = [Panel::Playlist, Panel::PianoRoll].into_iter().filter(|panel| open(*panel)).collect();
    let mut side = [Panel::Rack, Panel::Mixer].into_iter().filter(|panel| open(*panel)).map(|panel| Node::tabs(vec![panel], 0));
    let side = match (side.next(), side.next()) {
        (Some(rack), Some(mixer)) => Some(Node::split(Axis::Y, SplitSize::Ratio(MAX_RACK_SHARE), rack, mixer)),
        (one, _) => one,
    };
    // A window opened with the view comes to the front of its tab group, the piano roll over the playlist.
    let front = main.iter().position(|panel| *panel == Panel::PianoRoll).unwrap_or(0);
    let main = (!main.is_empty()).then(|| Node::tabs(main, front));
    match (main, side) {
        (Some(main), Some(side)) => Some(Node::split(Axis::X, SplitSize::FixedSecond(SIDE_WIDTH), main, side)),
        (main, side) => main.or(side),
    }
}

/// What may happen to `panel`: the browser and a plugin editor take no other panel as a tab, and
/// neither folds (production's browser column had no fold arrow, its editor band only its close).
fn permissions(panel: &Panel) -> Permissions {
    match panel {
        Panel::Browser | Panel::Plugin(_) => Permissions::ALL.accepts_tabs(false).collapses(false),
        _ => Permissions::ALL,
    }
}

/// Whether `panel` is a tab of a docked group that another tab of the group covers.
fn tab_behind(node: &Node<Panel>, panel: Panel) -> bool {
    match node {
        Node::Split { first, second, .. } => tab_behind(first, panel) || tab_behind(second, panel),
        Node::Tabs { panels, active, .. } => panels.iter().position(|shown| *shown == panel).is_some_and(|at| at != *active),
        Node::Dock { columns, .. } => {
            columns.iter().flat_map(|column| &column.groups).any(|group| group.panels.contains(&panel) && group.active_panel() != Some(&panel))
        }
        _ => false,
    }
}

/// Whether `panel` is in a floating window of `layout`.
fn floats(layout: &DockLayout<Panel>, panel: Panel) -> bool {
    layout.floating.iter().any(|window| window.contains(&panel))
}

/// The view's open flag of `panel`; a plugin editor's is its entry in `plugin_windows`.
fn open_field(panel: Panel) -> Option<fn(&mut loopcraft_engine::View) -> &mut bool> {
    match panel {
        Panel::Playlist => Some(|view| &mut view.playlist),
        Panel::PianoRoll => Some(|view| &mut view.piano_roll),
        Panel::Rack => Some(|view| &mut view.channel_rack),
        Panel::Mixer => Some(|view| &mut view.mixer),
        Panel::Browser => Some(|view| &mut view.browser),
        Panel::Plugin(_) => None,
    }
}

/// The view's floating flag of one of the four workspace windows.
fn floating_field(panel: Panel) -> Option<fn(&mut Floating) -> &mut bool> {
    match panel {
        Panel::Playlist => Some(|floating| &mut floating.playlist),
        Panel::PianoRoll => Some(|floating| &mut floating.piano_roll),
        Panel::Rack => Some(|floating| &mut floating.channel_rack),
        Panel::Mixer => Some(|floating| &mut floating.mixer),
        Panel::Browser | Panel::Plugin(_) => None,
    }
}

/// The saved frame of one of the four workspace windows: where it floats and whether it is folded.
fn frame_field(panel: Panel) -> Option<fn(&mut Frames) -> &mut Frame> {
    match panel {
        Panel::Playlist => Some(|frames| &mut frames.playlist),
        Panel::PianoRoll => Some(|frames| &mut frames.piano_roll),
        Panel::Rack => Some(|frames| &mut frames.channel_rack),
        Panel::Mixer => Some(|frames| &mut frames.mixer),
        Panel::Browser | Panel::Plugin(_) => None,
    }
}

/// Where `panel` floats until it is moved, from the workspace's top left corner, in the workspace
/// of a 1920 by 1080 app window (`HOME_ROOM`): production's first places, the rack's at the size it
/// asked for (the dock's limits keep it usable). The browser has none: it docks in its column, and
/// only a drag floats it, where the dock places it. A plugin editor has none either: it opens about
/// the workspace's centre (`Desk::open`) at its body's size.
fn first_rect(panel: Panel) -> Option<Rect> {
    match panel {
        Panel::Playlist => Some(Rect::from_min_size(egui::pos2(484.0, 18.0), PLAYLIST_HOME_SIZE)),
        Panel::Mixer => Some(Rect::from_min_size(egui::pos2(22.0, 482.0), MIXER_HOME_SIZE)),
        Panel::PianoRoll => Some(Rect::from_min_size(egui::pos2(271.0, 57.0), ROLL_HOME_SIZE)),
        Panel::Rack => Some(Rect::from_min_size(egui::pos2(108.0, 112.0), RACK_HOME_SIZE)),
        Panel::Browser | Panel::Plugin(_) => None,
    }
}

/// The panels whose open and floating state the view carries, the browser first so the others
/// dock beside its column.
const VIEWED: [Panel; 5] = [Panel::Browser, Panel::Playlist, Panel::PianoRoll, Panel::Rack, Panel::Mixer];

/// Where `panel` floats in `room` when it floats: where it was left (`view.frames`), else its
/// first place, production's scaled to a workspace smaller than a 1920 by 1080 window's. `None` for
/// a panel with neither.
fn float_rect(view: &mut loopcraft_engine::View, desk: &Desk, panel: Panel, room: Rect) -> Option<Rect> {
    let kept = frame_field(panel).and_then(|field| field(&mut view.frames).rect);
    if let Some([x, y, w, h]) = kept {
        return Some(Rect::from_min_size(room.min + vec2(x, y), vec2(w, h)));
    }
    let home = home_room(desk, room);
    let k = (home.size() / HOME_ROOM).min(egui::Vec2::splat(1.0));
    first_rect(panel).map(|first| {
        let size = first.size() * k;
        let size = if panel == Panel::Rack { size.max(RACK_WINDOW_LEAST).min(home.size()) } else { size };
        Rect::from_min_size(home.min + first.min.to_vec2() * k, size)
    })
}

/// The workspace a window's first place is measured in, as production's was: `room` beside the
/// browser's docked column (as it last showed, else as the layout first gives it), or all of
/// `room` with the browser closed or floating.
fn home_room(desk: &Desk, room: Rect) -> Rect {
    if !desk.is_open(Panel::Browser) || desk.is_floating(Panel::Browser) {
        return room;
    }
    let right = desk.browser_column.map_or(room.left() + room.width() * DOCK_SHARE, |column| column.right());
    Rect::from_min_max(egui::pos2(right.clamp(room.left(), room.right()), room.top()), room.max)
}

/// Brings the workspace in line with the view, the one carrier of what is open and what floats:
/// a panel a command opened opens, one it closed closes, one it floated floats and one it docked
/// docks; each plugin editor in `plugin_windows` floats, and a group whose entry went, or whose
/// plugin went, closes.
fn follow_view(app: &mut LoopcraftApp, room: Rect) {
    for panel in VIEWED {
        let open = open_field(panel).is_some_and(|field| *field(&mut app.session.view));
        if open && !app.desk.is_open(panel) {
            app.desk.open(panel, room);
        } else if !open && app.desk.is_open(panel) {
            app.desk.apply([Action::close(panel)]);
        }
        let Some(field) = floating_field(panel) else { continue };
        if !open {
            continue;
        }
        let float = *field(&mut app.session.view.floating);
        if float && !app.desk.is_floating(panel) {
            if let Some(rect) = float_rect(&mut app.session.view, &app.desk, panel, room) {
                app.desk.apply([Action::move_panel(panel, Target::float(rect))]);
            }
        } else if !float && app.desk.is_floating(panel) {
            let recorded = app.desk.workspace.floated().iter().find(|(floated, _)| *floated == panel).map(|(_, location)| location.clone());
            let action = match (recorded, app.desk.place(panel)) {
                (Some(location), _) => Some(Action::restore(panel, location)),
                (None, Some((anchor, placement))) => Some(Action::move_panel(panel, Target::at(anchor, placement))),
                (None, None) => None,
            };
            app.desk.apply(action);
        }
    }
    // A command that ran earlier in this frame's passes (a mixer track moved from its menu) may have moved or removed an
    // editor's plugin: each editor follows it first, or closes with it, before its panel opens.
    plugin::follow_windows(app);
    for target in app.plugin_windows.clone() {
        app.desk.open(Panel::Plugin(target), room);
    }
    let gone: Vec<Panel> = app
        .desk
        .workspace
        .layout()
        .panels()
        .into_iter()
        .filter(|panel| matches!(panel, Panel::Plugin(target) if !app.plugin_windows.contains(target)))
        .copied()
        .collect();
    app.desk.apply(gone.into_iter().map(Action::close));
}

/// Each viewed panel's state in `workspace`: open, floating, and the floating window's rect and
/// folded state.
fn states(workspace: &Workspace<Panel>) -> Vec<(Panel, bool, Option<(Rect, bool)>)> {
    let layout = workspace.layout();
    VIEWED
        .into_iter()
        .map(|panel| {
            let window = layout.floating.iter().find(|window| window.contains(&panel));
            let floating = window.map(|window| (window.rect, window.groups().iter().any(|group| group.minimized && group.panels.contains(&panel))));
            (panel, layout.contains(&panel), floating)
        })
        .collect()
}

/// Writes back what the dock changed in this pass, and only that: a command that ran inside the
/// pass changed the view after `before` was taken, and keeps its change. The open and floating
/// flags, the frames of floating windows (from `room`'s corner), and the plugin editors whose
/// group closed (from `opened_before`, the panels open as the pass began).
fn write_back(app: &mut LoopcraftApp, before: &[(Panel, bool, Option<(Rect, bool)>)], opened_before: &[Panel], room: Rect) {
    let after = states(&app.desk.workspace);
    for (now, then) in after.iter().zip(before) {
        if now == then {
            continue;
        }
        let (panel, open, floating) = *now;
        if let Some(field) = open_field(panel) {
            *field(&mut app.session.view) = open;
        }
        if !open {
            continue;
        }
        if let Some(field) = floating_field(panel) {
            *field(&mut app.session.view.floating) = floating.is_some();
        }
        // A window the dock floated in this pass (its menu's Float) floats where it was left (`view.frames`), else at
        // its first place, as one the view floats does (`float_rect`), not at the size of the slot it left.
        if let (Some((rect, _)), None, Some(kept)) = (floating, then.2, float_rect(&mut app.session.view, &app.desk, panel, room)) {
            if kept != rect {
                app.desk.apply([Action::move_floating(panel, kept)]);
            }
            continue;
        }
        if let (Some(field), Some((rect, folded))) = (frame_field(panel), floating) {
            let frame = field(&mut app.session.view.frames);
            let at = rect.min - room.min;
            frame.rect = Some([at.x, at.y, rect.width(), rect.height()]);
            frame.minimised = folded;
        }
    }
    let layout = app.desk.workspace.layout();
    let closed: Vec<Panel> = opened_before.iter().filter(|panel| !layout.contains(panel)).copied().collect();
    app.plugin_windows.retain(|target| !closed.contains(&Panel::Plugin(*target)));
}

/// View ▸ Close all unfocused windows: every floating window goes but the one in front (`front`,
/// the first entry of this pass's report); docked panels are part of the desk and stay.
fn close_unfocused(app: &mut LoopcraftApp, front: Option<FloatingWindow>) {
    let kept = front.and_then(|window| app.desk.floating_panel(window));
    let others: Vec<Panel> = app
        .desk
        .workspace
        .layout()
        .floating
        .iter()
        .filter(|window| kept.is_none_or(|kept| !window.contains(&kept)))
        .filter_map(|window| window.panels().next().copied())
        .collect();
    app.desk.apply(others.into_iter().map(Action::close_window));
    if kept.is_some() {
        let view = &mut app.session.view;
        let tools = &mut view.tools;
        for open in [&mut tools.generators, &mut tools.effects, &mut tools.performance, &mut tools.toolbars, &mut tools.log, &mut tools.script_output] {
            *open = false;
        }
        view.settings = None;
        view.workspace = None;
    }
}

/// View ▸ Align all channel editors: the open plugin editors side by side from the workspace's
/// top left corner, in rows, each in a cell the size of the largest, `gap` apart and from the corner.
fn align_editors(app: &mut LoopcraftApp, room: Rect, gap: f32) {
    let layout = app.desk.workspace.layout();
    let editors: Vec<(Panel, egui::Vec2)> = app
        .plugin_windows
        .iter()
        .filter_map(|target| {
            let panel = Panel::Plugin(*target);
            let window = layout.floating.iter().find(|window| window.contains(&panel))?;
            // The window is its body and the frame about it: the title row above, the body's inset at the sides and foot.
            let size = match app.desk.editor_bodies.iter().find(|(shown, _)| *shown == panel) {
                Some((_, body)) => {
                    let inset = (body.left() - window.rect.left()).max(0.0);
                    vec2(body.width() + 2.0 * inset, (body.bottom() - window.rect.top()).max(0.0) + inset)
                }
                None => window.rect.size(),
            };
            Some((panel, size))
        })
        .collect();
    let cell = editors.iter().fold(egui::Vec2::ZERO, |cell, (_, size)| cell.max(*size)) + vec2(gap, gap);
    let columns = (((room.width() - gap) / cell.x.max(1.0)) as usize).max(1);
    let moves = editors.into_iter().enumerate().map(|(n, (panel, size))| {
        let at = room.min + vec2(gap, gap) + vec2((n % columns) as f32 * cell.x, (n / columns) as f32 * cell.y);
        Action::move_floating(panel, Rect::from_min_size(at, size))
    });
    let moves: Vec<Action<Panel>> = moves.collect();
    app.desk.apply(moves);
}

/// The script name part of `panel`: its window's id, `panel.<id>` and the like.
fn key_id(panel: Panel) -> String {
    match panel {
        Panel::Plugin(target) => format!("{}.{target:?}", panel.id()),
        _ => panel.id().to_string(),
    }
}

/// The tab title of each open panel; an editor whose target went has none.
fn titles(app: &LoopcraftApp) -> Vec<(Panel, String)> {
    let panels = VIEWED.into_iter().chain(app.plugin_windows.iter().map(|target| Panel::Plugin(*target)));
    panels.filter_map(|panel| title(app, panel).map(|title| (panel, title))).collect()
}

/// A panel's title: its name, then where in the project it is, each part after a chevron (the
/// arrangement the playlist shows and the pattern it places, the channel the piano roll edits);
/// a plugin editor's is `plugin::title`.
fn title(app: &LoopcraftApp, panel: Panel) -> Option<String> {
    let project = &app.session.project;
    match panel {
        Panel::Plugin(target) => plugin::title(app, target),
        // An editor behind another's tab leaves the room to the one in front.
        Panel::Playlist | Panel::PianoRoll if app.desk.behind_tab(panel) => Some(panel.title().to_string()),
        Panel::Playlist => {
            let arrangement = project.arrangements.get(project.arrangement).map_or("", |a| a.name.as_str());
            let pattern = project.patterns.get(app.session.pattern).map_or("", |p| p.name.as_str());
            Some(format!("{} \u{2013} {arrangement} \u{203a} {pattern}", panel.title()))
        }
        Panel::PianoRoll => {
            let channel = project.channels.get(app.session.channel).map_or("", |c| c.name.as_str());
            Some(format!("{} \u{2013} {channel}", panel.title()))
        }
        Panel::Rack | Panel::Mixer | Panel::Browser => Some(panel.title().to_string()),
    }
}

/// What the dock reads of the panels, kept here so the spec revision moves only when a title or width limit changes.
#[derive(Clone, Debug, Default, PartialEq, PlainData)]
struct Specs {
    /// The tab title of each panel.
    titles: Vec<(Panel, String)>,
    /// Maximum browser width while docked.
    browser_limit: Option<f32>,
    /// Only the currently docked panels in a workspace too narrow for their usual minimums.
    compact: Vec<(Panel, f32)>,
}

impl PanelSpecs<Panel> for Specs {
    fn spec(&self, panel: &Panel) -> PanelSpec {
        let title = self.titles.iter().find(|(titled, _)| titled == panel).map_or_else(String::new, |(_, title)| title.clone());
        let least = |normal| self.compact.iter().find(|(key, _)| key == panel).map_or(normal, |(_, width)| *width);
        let spec = match panel {
            Panel::Browser => browser::spec(least(browser::LEAST_WIDTH), self.browser_limit),
            // The roll's keys act from every control of its panel, the header's tools included (L-213).
            Panel::PianoRoll => PanelSpec::new(title).limits(SizeLimits::at_least(vec2(least(LEFT_RESERVE), 0.0))).command_scope(Some(piano::SCOPE)),
            Panel::Playlist => PanelSpec::new(title).limits(SizeLimits::at_least(vec2(least(LEFT_RESERVE), 0.0))),
            Panel::Rack | Panel::Mixer => PanelSpec::new(title).limits(SizeLimits::at_least(vec2(least(SIDE_LEAST), 0.0))),
            Panel::Plugin(_) => PanelSpec::new(title).float_fits_content(),
        };
        // A body pads its own surface (`Bodies::body`), so the title bar's colour ends with the title bar.
        spec.body_pad(Pad::None)
    }

    fn permissions(&self, panel: &Panel) -> Permissions {
        permissions(panel)
    }
}

/// What one pass of the dock holds: the app, because a panel body needs it.
struct Bodies<'a> {
    app: &'a mut LoopcraftApp,
    /// The browser header and tree share one Back request during this dock pass.
    browser_back: Option<String>,
}

/// What every row of the rack and every strip of the mixer replays by, beside its own [`Stamps`]: the layout key holds
/// the selection and the preferences, and a live pass (an open menu, a stroke, a reveal) runs them all.
#[derive(Clone, Copy, MemoProps)]
pub(super) struct PanelModel {
    pub(super) layout: u64,
    pub(super) generation: u64,
    pub(super) live_pass: Option<u64>,
}

/// When each channel or insert last changed, so that dragging one knob runs one row and not the whole panel.
#[derive(Default)]
pub(super) struct Stamps {
    project: Option<Arc<loopcraft_project::Project>>,
    edits: u64,
    items: Vec<u64>,
}

impl Stamps {
    /// Follows `project`: of its `count` items, those that are not the `same` as in the project last followed are
    /// stamped anew, and all of them when `soloed` changes: whether any item is on solo decides which others sound.
    pub(super) fn follow(
        &mut self,
        project: &Arc<loopcraft_project::Project>,
        count: usize,
        soloed: impl Fn(&loopcraft_project::Project) -> bool,
        same: impl Fn(&loopcraft_project::Project, &loopcraft_project::Project, usize) -> bool,
    ) {
        if self.project.as_ref().is_some_and(|last| Arc::ptr_eq(last, project)) {
            return;
        }
        self.edits += 1;
        self.items.resize(count, self.edits);
        if let Some(last) = &self.project {
            let all = soloed(last) != soloed(project);
            for (i, stamp) in self.items.iter_mut().enumerate() {
                if all || !same(last, project, i) {
                    *stamp = self.edits;
                }
            }
        }
        self.project = Some(Arc::clone(project));
    }

    pub(super) fn of(&self, i: usize) -> u64 {
        self.items.get(i).copied().unwrap_or_default()
    }
}

/// The rack and mixer share a split with editors that can change every frame.
/// Replay each body independently, leaving its header and dock live.
#[derive(MemoProps)]
struct PanelInputs<'a> {
    layout: u64,
    generation: u64,
    revision: u64,
    lights: Vec<u32>,
    version: Option<u64>,
    live_pass: Option<u64>,
    #[memo_props(
        covered_by = "version",
        reason = "generation and revision track edits, layout tracks selection and preferences, lights and version track live values, live_pass forces runs"
    )]
    app: &'a mut LoopcraftApp,
}

impl<'a> PanelInputs<'a> {
    fn new(app: &'a mut LoopcraftApp, ui: &Ui, panel: Panel) -> Self {
        use std::hash::{DefaultHasher, Hash, Hasher};

        // A knob drag changes the project on each move. Show its new values, but let the
        // controls keep their measurements. A real size change still triggers a sizing pass.
        let session = &app.session;
        app.desk.observe_controls(session);
        let mut state = DefaultHasher::new();
        (session.channel, loopcraft_engine::prefs::revision()).hash(&mut state);
        let (version, lights) = if panel == Panel::Rack {
            rack::layout_key(app, ui).hash(&mut state);
            ((!app.rack_stroke.in_progress()).then_some(0), rack::lights(app))
        } else {
            let strips = &session.project.mixer;
            (session.insert, &session.together, session.view.mixer_layout as u8, strips.len()).hash(&mut state);
            if let Some(strip) = strips.get(session.insert) {
                for slot in &strip.effects {
                    slot.plugin.kind.hash(&mut state);
                }
            }
            // The release and next press of a double-click can arrive together.
            // The strip then receives its final release one pass after the pointer. Run
            // both passes so the cached strip cannot swallow the rename action.
            let released = ui.input(|input| input.pointer.any_released());
            (mixer::content(app).filter(|_| !released), Vec::new())
        };
        // Menus can read changing preset and plug-in lists outside the project.
        let version = version.filter(|_| !crate::widgets::menu_or_modal_open(ui.ctx()));
        let live_pass = version.is_none().then(|| ui.ctx().cumulative_pass_nr());
        let revision = if panel == Panel::Rack { session.rack_revision } else { session.mixer_revision };
        Self { layout: state.finish(), generation: app.desk.generation, revision, lights, version, live_pass, app }
    }

    fn model(&self) -> PanelModel {
        PanelModel { layout: self.layout, generation: self.generation, live_pass: self.live_pass }
    }
}

impl Bodies<'_> {
    fn contents(&mut self, panel: &Panel, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        // With titled headers a single panel takes its title from the floating window. The dock
        // omits the whole group header in that case, so keep its tools just below the title bar.
        let panels = std::slice::from_ref(panel);
        let alone = self
            .app
            .desk
            .workspace
            .layout()
            .floating
            .iter()
            .any(|window| !window.column.iconic && matches!(window.groups(), [group] if !group.minimized && group.panels.as_slice() == panels));
        if alone {
            if *panel == Panel::Rack {
                // The other panels already supply their own row. The rack uses the header's.
                Bar::new("Channel rack tools", BarKind::Tool).show(ui, |ui, _| self.group_header(panels, 0, ui, cx));
            } else {
                self.group_header(panels, 0, ui, cx);
            }
        }
        let app = &mut *self.app;
        match *panel {
            Panel::Playlist => shown_apart(ui, &mut |ui| playlist::show(app, ui)),
            Panel::PianoRoll => {
                shown_apart(ui, &mut |ui| piano::show(app, ui, cx));
                // What the roll did to the notes itself, it has brought its selection in line with.
                app.piano.held.keep(&app.session.project);
            }
            Panel::Rack | Panel::Mixer => {
                let inputs = PanelInputs::new(app, ui, *panel);
                let layout = inputs.layout;
                let show: fn(&mut PanelInputs<'_>, &mut Ui) = if *panel == Panel::Rack {
                    |inputs, ui| {
                        #[cfg(test)]
                        if !ui.is_sizing_pass() {
                            inputs.app.desk.rack_runs += 1;
                        }
                        let model = inputs.model();
                        shown_apart(ui, &mut |ui| rack::show(inputs.app, ui, model, &inputs.lights))
                    }
                } else {
                    |inputs, ui| {
                        #[cfg(test)]
                        if !ui.is_sizing_pass() {
                            inputs.app.desk.mixer_runs += 1;
                        }
                        let model = inputs.model();
                        shown_apart(ui, &mut |ui| mixer::show(inputs.app, ui, model))
                    }
                };
                MemoView::new(("desk.body", panel), inputs, show).layout_version(layout).show(ui);
                // Meter rooms must run outside both the strip and the panel replay.
                if *panel == Panel::Mixer {
                    mixer::show_live_meters(app, ui);
                }
            }
            Panel::Browser => {
                // Docked, its column is beside the workspace the windows' first places are measured in.
                app.desk.browser_column = (!app.desk.is_floating(Panel::Browser)).then(|| ui.max_rect());
                shown_apart(ui, &mut |ui| browser::show(app, ui, self.browser_back.as_deref()));
            }
            Panel::Plugin(target) => {
                shown_apart(ui, &mut |ui| plugin::editor_body(app, ui, target));
                let body = ui.min_rect();
                let bodies = &mut app.desk.editor_bodies;
                bodies.retain(|(panel, _)| *panel != Panel::Plugin(target));
                bodies.push((Panel::Plugin(target), body));
            }
        }
    }
}

impl DockPanels<Panel> for Bodies<'_> {
    fn body(&mut self, panel: &Panel, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        self.app.follow_user_in(ui);
        let (part, surface, pad) = match panel {
            Panel::Browser => (Some(theme::Part::Tree), SurfaceKind::Background, Pad::None),
            Panel::Playlist | Panel::PianoRoll => (None, SurfaceKind::Canvas, Pad::Control),
            Panel::Mixer => (Some(theme::Part::Mixer), SurfaceKind::Canvas, Pad::Tight),
            Panel::Rack => (None, SurfaceKind::Chrome, Pad::Regular),
            Panel::Plugin(_) => (None, SurfaceKind::Panel, Pad::Regular),
        };
        // Two open editors are measured apart.
        let body = built_apart(|| {
            let body = Stack::new().id_salt(("body", *panel)).theme(part.map_or_else(|| theme::own(ui), |part| part.scope(ui))).surface(surface).pad(pad);
            // An editor's window is as large as its controls.
            if matches!(panel, Panel::Plugin(_)) { body } else { body.fill() }
        });
        let _ = body.show(ui, |ui, _| self.contents(panel, ui, cx));
    }

    /// A panel whose spec names a command scope has its header shown as an instance of the scope:
    /// what is fired at it reaches `cx`, which the panel's tools take from.
    fn group_header(&mut self, panels: &[Panel], active: usize, ui: &mut Ui, cx: &mut BodyCx<'_>) {
        let app = &mut *self.app;
        match panels.get(active) {
            Some(Panel::Browser) => shown_apart(ui, &mut |ui| self.browser_back = browser::header(app, ui)),
            Some(Panel::Playlist) => shown_apart(ui, &mut |ui| playlist::tools(app, ui)),
            Some(Panel::PianoRoll) => shown_apart(ui, &mut |ui| piano::tools(app, ui, cx)),
            Some(Panel::Rack) => shown_apart(ui, &mut |ui| rack::tools(app, ui)),
            _ => {}
        }
    }

    fn header_place(&self, panels: &[Panel], active: usize) -> HeaderPlace {
        match panels.get(active) {
            // The tools keep their room at the browser's least width; the title gives way.
            Some(Panel::Browser) => HeaderPlace::start_capped(TOOLS_SHARE),
            // The editor tools sit before both tabs on the same row. Keep a majority of the
            // line for the tools even when a project gives a channel or arrangement a long name.
            Some(Panel::PianoRoll | Panel::Playlist) => HeaderPlace::start_capped(0.6),
            // Let the title shorten before the channel filter reaches the panel menu.
            Some(Panel::Rack) => HeaderPlace::end_capped(TOOLS_SHARE),
            _ => HeaderPlace::end(TOOLS_SHARE),
        }
    }

    fn source_key(&self, source: &SourceKind<Panel>) -> Option<Arc<str>> {
        match source {
            SourceKind::Tab(panel) => Some(format!("panel.{}.tab", key_id(*panel)).into()),
            SourceKind::WindowGrip(panel) => Some(format!("panel.{}.titlebar", key_id(*panel)).into()),
            SourceKind::Divider(DividerKind::ColumnEdge(Panel::Browser)) => Some(browser::DIVIDER_KEY.into()),
            _ => None,
        }
    }

    fn source_hint(&self, source: &SourceKind<Panel>) -> Option<craft::ui::runtime::env::Label> {
        match source {
            SourceKind::Divider(DividerKind::ColumnEdge(Panel::Browser)) => Some("Drag to resize the browser".into()),
            SourceKind::Divider(_) => Some("Drag to resize the panels".into()),
            _ => None,
        }
    }

    fn menu_key(&self, panel: &Panel) -> Option<Arc<str>> {
        Some(format!("panel.{}.menu", key_id(*panel)).into())
    }

    fn menu_rows_key(&self, panel: &Panel) -> Option<Arc<str>> {
        self.panel_key(panel)
    }

    fn panel_key(&self, panel: &Panel) -> Option<Arc<str>> {
        Some(format!("panel.{}", key_id(*panel)).into())
    }
}

#[test]
fn shrinking_the_desk_keeps_the_browser_clear_of_the_playlist() {
    let mut demo = loopcraft_engine::Session::default();
    demo.execute("file.openDemo", &serde_json::json!({})).unwrap();
    crate::rig::tiled(&mut demo);
    let mut desk = crate::rig::Rig::sized(demo, 1.0 / 60.0, vec2(1024.0, 600.0), 1.0, crate::LoopcraftApp::with_custom_chrome);
    desk.run("view.browser", serde_json::json!({"open": true}));
    desk.set_size(vec2(480.0, 320.0));
    desk.frames(6);
    let browser = desk.rect("panel.browser");
    let playlist = desk.rect("panel.playlist");
    let rack = desk.rect("panel.channelRack");
    assert!(browser.is_positive() && playlist.is_positive() && rack.is_positive());
    assert!(browser.right() <= playlist.left() && playlist.right() <= rack.left(), "{browser:?} {playlist:?} {rack:?}");
    assert!(playlist.contains(desk.rect("panel.playlist.tab").center()));
    assert!(playlist.contains(desk.rect("playlist.tool.draw").center()));
    let pattern = desk.rect("playlist.pattern2");
    assert!(playlist.contains_rect(pattern));
    desk.click_at(pattern.center(), serde_json::json!({}));
    desk.frames(2);
    assert_eq!(desk.app().session.pattern, 2, "the picker row still has a selectable body");
    desk.run("playlist.track", serde_json::json!({"track": 1, "locked": true}));
    desk.frames(3);
    assert!(desk.app().session.project.tracks[1].locked);
    desk.click_at(desk.rect("playlist.pattern1").center(), serde_json::json!({}));
    desk.frames(2);
    assert_eq!(desk.app().session.pattern, 1, "the lock leaves the pattern row operable");
    desk.set_size(vec2(1024.0, 600.0));
    desk.frames(6);
    assert!(desk.rect("panel.playlist").width() > playlist.width());
    assert!(desk.rect("panel.browser").width() > browser.width());
}

#[test]
fn a_floating_editor_allows_the_settled_mixer_to_replay_and_still_follow_edits() {
    let mut session = loopcraft_engine::Session::default();
    crate::rig::tiled(&mut session);
    session.view.piano_roll = true;
    session.view.floating.piano_roll = true;
    let mut rig = crate::rig::Rig::windows(session, 1.0 / 60.0, |app| app);
    rig.frames(16);
    assert!(rig.app().desk.is_floating(Panel::PianoRoll));
    let key = "mixer.1.volume";
    let level = rig.value(key).unwrap();
    let runs = rig.app().desk.mixer_runs;
    assert!(runs > 0);
    rig.frames(4);
    assert_eq!(rig.app().desk.mixer_runs, runs, "an editor with keyboard focus does not keep the mixer live");
    assert_eq!(rig.value(key).unwrap(), level);
    rig.run("mixer.set", serde_json::json!({"insert": 1, "volume": 0.3}));
    assert!(rig.app().desk.mixer_runs > runs);
    assert_ne!(rig.value(key).unwrap(), level);
}

/// What must not creep back: an edit that runs rows and strips it does not show makes every drag drop frames.
#[test]
fn an_edit_runs_only_the_row_or_strip_it_changes() {
    use craft::ui::testing::{MemoRun, last_frame_memo_runs};
    let mut session = loopcraft_engine::Session::default();
    session.execute("file.openDemo", &serde_json::json!({})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    rig.frames(8);
    let mut ran = |command: &str, params: serde_json::Value| {
        rig.h.state_mut().exec(command, params);
        rig.frames(1);
        let runs = last_frame_memo_runs(&rig.h.ctx);
        // A view that ran in both passes of a frame counts once.
        let of = |view: &str| {
            let ran = runs.iter().filter(|(name, _, run)| name.contains(view) && *run == MemoRun::Ran);
            ran.map(|(_, id, _)| *id).collect::<std::collections::HashSet<_>>().len()
        };
        [of("RowInputs"), of("StripInputs"), of("TreeInputs"), of("PickerInputs")]
    };
    // The first edit of a drag adds its row to the browser's history; the ones measured continue it.
    ran("channel.set", serde_json::json!({"channel": 0, "pan": 0.3, "drag": "pan"}));
    assert_eq!(ran("channel.set", serde_json::json!({"channel": 0, "pan": 0.4, "drag": "pan"})), [1, 0, 0, 0]);
    assert_eq!(ran("channel.set", serde_json::json!({"channel": 0, "pan": 0.5, "drag": "pan"})), [1, 0, 0, 0]);
    ran("mixer.set", serde_json::json!({"insert": 1, "volume": 0.3, "drag": "volume"}));
    assert_eq!(ran("mixer.set", serde_json::json!({"insert": 1, "volume": 0.4, "drag": "volume"})), [0, 1, 0, 0]);
    assert_eq!(ran("mixer.set", serde_json::json!({"insert": 1, "volume": 0.5, "drag": "volume"})), [0, 1, 0, 0]);
    ran("playlist.moveClips", serde_json::json!({"clips": [0], "dtrack": 1, "drag": "clip"}));
    assert_eq!(ran("playlist.moveClips", serde_json::json!({"clips": [0], "dtrack": 1, "drag": "clip"})), [0; 4]);
    // The rows' notes are drawn over the pattern's length, past the buttons a row has too.
    ran("pattern.length", serde_json::json!({"pattern": 0, "bars": 8}));
    assert!(ran("pattern.length", serde_json::json!({"pattern": 0, "bars": 16}))[0] > 1);
}

#[test]
fn a_live_clip_drag_replays_the_rack_and_mixer_but_release_and_undo_still_reach_them() {
    use crate::rig::Rig;
    use serde_json::json;

    let mut session = loopcraft_engine::Session::default();
    session.view.browser = false;
    session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
    let mut rig = Rig::with(session, 1.0 / 60.0);
    rig.frames(10);
    let runs = |rig: &Rig| (rig.app().desk.rack_runs, rig.app().desk.mixer_runs);
    let before = rig.app().session.project.clips.clone();
    let from = rig.rect("playlist.clip.0").center();
    rig.send("ui.pointer_down", json!({"x":from.x,"y":from.y}));
    let step = from.x + 96.0 * rig.app().playlist.px_per_tick();
    rig.send("ui.move", json!({"x":step,"y":from.y}));
    let first = rig.app().session.project.clips[0].start;
    assert!(first > before[0].start);
    let held = runs(&rig);
    assert!(held.0 > 0 && held.1 > 0);
    let x = step + 96.0 * rig.app().playlist.px_per_tick();
    let y = rig.rect("playlist.track1.name").center().y;
    rig.send("ui.move", json!({"x":x,"y":y}));
    let moved = &rig.app().session.project.clips[0];
    assert!(moved.start > first && moved.track == 1);
    assert!(rig.rect("playlist.clip.0").contains(egui::pos2(x, y)));
    assert_eq!(runs(&rig), held, "clip motion alone leaves the side panels settled");
    rig.send("ui.pointer_up", json!({"x":x,"y":y}));
    assert!(runs(&rig).1 > held.1, "release still runs the mixer");
    let released = runs(&rig);
    rig.run("edit.undo", json!({}));
    assert_eq!(rig.app().session.project.clips, before);
    assert!(runs(&rig).0 > released.0 && runs(&rig).1 > released.1, "undo invalidates both panels");
}

#[test]
fn a_clip_move_cannot_hide_an_intervening_edit_or_a_replacement_at_the_same_revision() {
    use serde_json::json;

    let mut session = loopcraft_engine::Session::default();
    session.execute("playlist.addClip", &json!({"track":0,"start":384,"len":384})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    rig.frames(10);
    let move_clip = |app: &mut LoopcraftApp| {
        app.clip_command("playlist.moveClips", json!({"clips":[0],"dstart":96,"dtrack":0,"drag":"clip motion"})).unwrap();
    };
    let levels = |rig: &crate::rig::Rig| {
        let tree = rig.tree();
        ["rack.0.volume", "mixer.1.volume"].map(|key| tree.find_key(key).into_iter().find_map(|node| tree.numeric_of(node)?.value).expect("the visible level"))
    };
    let initial = levels(&rig);
    move_clip(rig.h.state_mut());
    rig.frames(3);
    assert_eq!(levels(&rig), initial);
    // Replace the project just before another drag step, without changing its revision.
    let project = Arc::make_mut(&mut rig.h.state_mut().session.project);
    project.channels[0].volume = 0.15;
    project.mixer[1].volume = 0.2;
    move_clip(rig.h.state_mut());
    rig.frames(3);
    let replaced = levels(&rig);
    assert!(replaced[0] < initial[0] && replaced[1] < initial[1]);
    // An ordinary edit between two moves in the same pass must reach the strips too.
    let app = rig.h.state_mut();
    move_clip(app);
    app.exec("mixer.set", json!({"insert":1,"volume":0.7})).unwrap();
    move_clip(app);
    rig.frames(3);
    assert!(levels(&rig)[1] > replaced[1]);
}

#[test]
fn stereo_readings_fall_while_the_mixer_replays_and_follow_the_resized_fader() {
    use crate::rig::Rig;
    let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 64]));
    rig.frames(2);
    let readings = |rig: &Rig| {
        let tree = rig.tree();
        ["mixer.1.meter.channel.0", "mixer.1.meter.channel.1"]
            .map(|key| tree.find_key(key).into_iter().find_map(|node| tree.numeric_of(node)?.value).expect("a live stereo level"))
    };
    let fader = rig.rect("mixer.1.volume");
    let silent = readings(&rig);
    rig.h.state_mut().meters[1] = [0.9, 0.5];
    rig.frames(6);
    let high = readings(&rig);
    assert!(high[0] > high[1] && high[1] > silent[1]);
    assert_eq!(rig.rect("mixer.1.volume"), fader, "the first signal must not move the fader");
    let held = rig.value("mixer.1.peak").unwrap();
    let runs = rig.app().desk.mixer_runs;
    rig.frames(3);
    let low = readings(&rig);
    assert!(low[0] < high[0] && low[1] < high[1]);
    assert_eq!(rig.value("mixer.1.peak"), Some(held));
    assert_eq!(rig.app().desk.mixer_runs, runs, "falling levels must not rebuild the bank");
    for height in [660.0, 990.0] {
        rig.set_size(egui::vec2(1600.0, height));
        rig.frames(4);
        let meter = rig.rect("mixer.1.meter");
        let fader = rig.rect("mixer.1.volume");
        assert!(meter.is_positive() && meter.left() >= fader.right());
        assert_eq!(meter.y_range(), fader.y_range());
    }
    rig.h.state_mut().meters[1] = [0.0; 2];
    rig.frames(2);
    assert_eq!(readings(&rig), silent, "the last replay clears both channels");
}

#[test]
fn tiled_editor_tools_precede_the_titles_and_keep_both_tabs_clickable() {
    use crate::rig::Rig;
    use serde_json::json;

    let mut rig = Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.set_size(vec2(1600.0, 900.0));
    rig.run("view.browser", json!({"open": true}));
    let check = |rig: &Rig, keys: &[&str]| {
        let tree = rig.tree();
        let mut previous: Option<Rect> = None;
        for &key in keys {
            let rect = rig.rect(key);
            assert!(rect.is_positive() && tree.find_key(key).into_iter().any(|node| !tree.clipped(node)), "{key} clipped at {rect:?}");
            if let Some(left) = previous {
                assert!(
                    left.right() <= rect.left() && left.bottom().min(rect.bottom()) > left.top().max(rect.top()),
                    "{key} at {rect:?} must follow {left:?} on the same line"
                );
            }
            previous = Some(rect);
        }
    };
    check(&rig, &["playlist.tool.draw", "playlist.snap", "panel.playlist.tab", "panel.playlist.menu"]);
    rig.run("view.pianoRoll", json!({"open": true}));
    check(&rig, &["piano.tool.draw", "piano.snap", "panel.pianoRoll.tab", "panel.playlist.tab", "panel.pianoRoll.menu"]);
    rig.click_at(rig.rect("panel.playlist.tab").center(), json!({}));
    assert!(rig.has("playlist.grid"));
    rig.click_at(rig.rect("panel.pianoRoll.tab").center(), json!({}));
    assert!(rig.has("piano.ruler"));
}

#[test]
fn floating_panels_keep_their_header_tools() {
    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.key("F7");
    let tools = [("channelRack", "rack.filter"), ("playlist", "playlist.tool.draw"), ("pianoRoll", "piano.tool.draw"), ("browser", "browser.options")];
    for (panel, tool) in tools {
        if !rig.has(&format!("panel.{panel}.menu")) {
            rig.click(&format!("panel.{panel}.tab"));
        }
        crate::tests_journeys::panel_row(&mut rig, panel, "undock");
        let title = rig.rect(&format!("panel.{panel}.titlebar"));
        let button = rig.rect(tool);
        assert!(button.is_positive() && button.center().y > title.bottom(), "{tool} at {button:?}, title at {title:?}");
        crate::tests_journeys::panel_row(&mut rig, panel, "dock");
        assert_eq!(rig.tree().find_key(tool).len(), 1, "{tool} is back in the dock header");
    }
}

#[test]
fn switching_to_windows_keeps_the_mixer_behind_the_floating_rack() {
    let mut session = loopcraft_engine::Session::default();
    session.execute("file.openDemo", &serde_json::json!({})).unwrap();
    let mut rig = crate::rig::Rig::with(session, 1.0 / 60.0);
    rig.run("view.layout", serde_json::json!({"tiled": false}));
    assert!(rig.app().desk.is_floating(Panel::Rack) && rig.has("rack.0.volume"));
    assert!(rig.has("mixer.0.select") && !rig.has("playlist.grid"));
    rig.click("panel.playlist.tab");
    assert!(rig.has("playlist.grid") && !rig.has("mixer.0.select"));
}

#[test]
fn double_clicking_a_floating_rack_title_gives_the_rack_the_workspace() {
    let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 1.0 / 60.0);
    rig.run("view.layout", serde_json::json!({"tiled": false}));
    rig.frames(4);
    let title = "panel.channelRack.titlebar";
    assert!(rig.has(title) && rig.has("rack.0.volume"));
    rig.double_click(title);
    rig.frames(4);
    assert!(!rig.has(title) && rig.has("rack.0.volume") && rig.has("panel.channelRack.tab"));
    assert!(!rig.app().desk.is_floating(Panel::Rack));
    rig.double_click("panel.channelRack.tab");
    rig.frames(4);
    assert!(rig.app().desk.is_floating(Panel::Rack) && rig.has(title) && rig.has("rack.0.volume"));
}

#[test]
fn the_initial_floating_rack_keeps_steps_in_reach_on_a_small_screen() {
    let mut rig = crate::rig::Rig::sized(loopcraft_engine::Session::default(), 1.0 / 60.0, vec2(1024.0, 600.0), 1.0, |app| app);
    rig.run("view.layout", serde_json::json!({"tiled":false}));
    assert!(rig.app().desk.is_floating(Panel::Rack));
    assert!(rig.rect("panel.channelRack").contains_rect(rig.rect("rack.0.step3")));
    assert!(rig.rect("rack.1.volume").bottom() < rig.rect("rack.add").top());
}
