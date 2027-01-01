//! The app in the headless harness, driven as an agent drives it: every step is a request on the
//! control channel, and the frames its input takes to play back. What is on screen is read from
//! the root viewport's access tree, and file dialogs are answered from a scripted file service.

use std::collections::BTreeMap;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft::automation::control::{ControlChannel, ControlRequest};
use craft::host::ScriptedFiles;
use craft::ui::runtime::egui::access::AccessTree;
use craft::ui::runtime::egui::repaint::NEXT_FRAME;
use craft::ui::runtime::windows::WindowHost;
use craft::window::system::NoWindows;
use egui::{Pos2, Rect, Vec2, ViewportId, vec2};
use egui_kittest::Harness;
use loopcraft_audio::hosted::{self, Loader, Note, Param, Transport};
use loopcraft_engine::{Session, scope};
use serde_json::{Value, json};

use crate::LoopcraftApp;

/// The default workspace for a desktop test with no special size requirement.
const TEST_DESK: Vec2 = vec2(1400.0, 900.0);

/// The frames a control request has, for its input to play back and its effects to settle.
const REQUEST_FRAMES: usize = 24;

/// Quiet frames in a row before the rest of a wait is skipped.
const IDLE_FRAMES: usize = 2;

/// The preferences, the browser's library and the user's presets of a test are its own (never the
/// real user's, never another test's), starting from the defaults. Every app made in a test asks
/// (`LoopcraftApp::new`); a test whose session runs commands before there is an app asks first.
pub(crate) fn scratch_data() {
    if !scope::isolated() {
        scope::isolate();
    }
}

/// The desk most tests were written against, as the app starts: the tiled layout, every window
/// docked and the mixer open under the rack, whatever a test's session was given before (the
/// windows layout floats and stacks windows, so a control can lie under another window). A test
/// of the windows layout leaves it out.
pub(crate) fn tiled(session: &mut Session) {
    session.view.layout = loopcraft_engine::views::Layout::Tiled;
    session.view.floating = loopcraft_engine::views::Floating::default();
    session.view.mixer = true;
}

/// As [`scratch_data`], kept in a folder the test knows, for the files it puts there and looks for.
pub(crate) fn sandbox(name: &str) -> std::path::PathBuf {
    scope::isolate();
    let dir = std::env::temp_dir().join(format!("loopcraft-ui-{name}-{}", std::process::id()));
    // Nothing a run before left there.
    let _ = std::fs::remove_dir_all(&dir);
    loopcraft_engine::autosave::set_data_dir(dir.clone());
    dir
}

/// A plugin of more parameters than a menu has room for (from 100 on), the second of which
/// automation cannot drive, and whose state is more than a project keeps.
struct Knobs;
impl hosted::Plugin for Knobs {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn too_large(&self) -> bool {
        true
    }
    fn params(&self) -> Vec<Param> {
        let param =
            |id, name: &str, automatable| Param { id, name: name.into(), min: 0.0, max: 10.0, default: 2.5, normal_default: 0.25, steps: 0, automatable };
        let more = (100..160).map(|id| param(id, "Knob", true));
        [param(3, "Cutoff", true), param(8, "Meter", false), param(12, "Drive", true)].into_iter().chain(more).collect()
    }
}

/// A plugin with one knob, in an editor of its own, whose whole state is where that is turned to.
struct Kept {
    path: String,
    /// How often it gave its state.
    given: u32,
}

/// The id of the plugin that is a [`Kept`].
pub(crate) const KEPT: &str = "kept";

/// Where the knob of each [`Kept`] is, by the plugin's path: each test has a path of its own.
static KNOBS: Mutex<BTreeMap<String, u8>> = Mutex::new(BTreeMap::new());

/// Where the knob of a [`Kept`] is stuck: it fails to give its state.
pub(crate) const STUCK: u8 = u8::MAX;

/// Where the state of a [`Kept`] is another one each time it is asked for.
pub(crate) const RESTLESS: u8 = u8::MAX - 1;

/// Turns the knob in the own editor of the [`Kept`] at `path`.
pub(crate) fn turn_knob(path: &str, to: u8) {
    KNOBS.lock().unwrap().insert(path.into(), to);
}

impl Kept {
    fn knob(&self) -> Option<u8> {
        KNOBS.lock().unwrap().get(&self.path).copied()
    }
}

impl hosted::Plugin for Kept {
    fn process(&mut self, _: &[Note], _: &Transport, _: &mut [f32], _: &mut [f32]) {}
    fn save(&mut self) -> Option<Vec<u8>> {
        self.given += 1;
        match self.knob()? {
            STUCK => None,
            RESTLESS => Some(self.given.to_le_bytes().to_vec()),
            knob => Some(vec![knob]),
        }
    }
    fn failed(&self) -> bool {
        self.knob() == Some(STUCK)
    }
    fn handle(&self) -> u64 {
        1
    }
}

struct Stand;

impl Loader for Stand {
    fn load(&self, plugin: &loopcraft_project::Hosted, _: &[u8], _: f32, _: usize) -> Result<Box<dyn hosted::Plugin>, String> {
        if plugin.id == KEPT { Ok(Box::new(Kept { path: plugin.path.clone(), given: 0 })) } else { Ok(Box::new(Knobs)) }
    }
}

/// Has this process load installed plugins, once and for all its tests: a test that calls it not
/// must not depend on whether one is loaded.
pub(crate) fn load_plugins() {
    hosted::set_loader(Box::new(Stand));
}

/// The app in the harness with its control channel, its file service and the window size it was
/// given.
pub(crate) struct Rig {
    /// Boxed: the harness holds the app (some 13 KB), and a rig held by value would keep that much
    /// of every frame's stack in its caller's.
    pub h: Box<Harness<'static, LoopcraftApp>>,
    tx: Sender<ControlRequest>,
    files: Arc<ScriptedFiles>,
    size: Vec2,
    /// Seconds from one frame to the next.
    pub step: f32,
    /// The time the next frame runs at, in seconds.
    clock: f64,
    /// Every wait for a frame the app asks for. A frame's output has only its shortest.
    asked: Receiver<Duration>,
    /// The times those waits end at, in seconds, that no frame has reached yet.
    wakes: Vec<f64>,
}

impl Rig {
    /// The app on `session`, `step` seconds from one frame to the next.
    pub fn with(session: Session, step: f32) -> Rig {
        Rig::hosted(session, step, |app| app)
    }

    /// As [`Rig::with`], the app set up as its host would (`with_custom_chrome` and the like).
    pub fn hosted(mut session: Session, step: f32, host: impl FnOnce(LoopcraftApp) -> LoopcraftApp + 'static) -> Rig {
        tiled(&mut session);
        Rig::windows(session, step, host)
    }

    /// As [`Rig::hosted`], on the desk `session` has (the windows layout, when it was switched to).
    pub fn windows(session: Session, step: f32, host: impl FnOnce(LoopcraftApp) -> LoopcraftApp + 'static) -> Rig {
        Rig::sized(session, step, TEST_DESK, 1.0, host)
    }

    /// As [`Rig::windows`], in a window of `size` points shown at `scale` pixels a point.
    pub fn sized(session: Session, step: f32, size: egui::Vec2, scale: f32, host: impl FnOnce(LoopcraftApp) -> LoopcraftApp + 'static) -> Rig {
        let (tx, rx) = channel();
        let files = Arc::new(ScriptedFiles::new());
        let given: Arc<dyn craft::host::Files> = files.clone();
        let (ask, asked) = channel();
        let harness = Harness::builder().with_size(size).with_pixels_per_point(scale).with_step_dt(step);
        let h = harness.build_eframe(move |cc| {
            // The tree is kept from the first frame on, so every read below has one.
            WindowHost::of(&cc.egui_ctx).keep_access_tree();
            // Nobody listens once the rig is gone.
            cc.egui_ctx.set_repaint_observer(move |info| _ = ask.send(info.delay));
            // No system to follow, nor to ask which mouse buttons are down: every machine runs the tests alike.
            let mut app = host(LoopcraftApp::new(session).install_on(&cc.egui_ctx, Arc::new(NoWindows)).expect("the framework installs on a fresh context"));
            app.attach_control(ControlChannel::new(rx), None);
            app.attach_files(given);
            app
        });
        // The clock goes on from the frames the harness ran while it was built.
        let clock = h.ctx.input(|input| input.time) + f64::from(step);
        let mut rig = Rig { h: Box::new(h), tx, files, size, step, clock, asked, wakes: Vec::new() };
        rig.frames(3);
        rig
    }

    /// Run each frame with its events together. The eframe harness calls the app's raw input
    /// hook before the first pass. Queuing events one at a time would give each its own frame
    /// and pull the clicks of a double-click apart.
    pub fn frames(&mut self, n: usize) {
        for _ in 0..n {
            // A second pass in one frame must not age the input clock.
            let now = self.clock;
            self.h.input_mut().time = Some(now);
            self.clock += f64::from(self.step);
            self.h.step();
            self.keep_wakes(now);
        }
    }

    /// Drops the waits the frame at `now` ended, and adds those asked for since the frame before.
    fn keep_wakes(&mut self, now: f64) {
        self.wakes.retain(|end| *end > now);
        // A nanosecond less, so that its rounding cannot carry the end past its frame.
        self.wakes.extend(self.asked.try_iter().map(|wait| now + wait.saturating_sub(NEXT_FRAME).as_secs_f64()));
    }

    /// The window at another size, in points; [`Rig::size`] reads it back.
    pub fn set_size(&mut self, size: Vec2) {
        self.size = size;
        self.h.set_size(size);
    }

    /// The window size the rig last set, in points.
    pub fn size(&self) -> Vec2 {
        self.size
    }

    /// Sends a control request; its reply comes once frames have run.
    pub fn post(&self, method: &str, params: Value) -> Receiver<Value> {
        let (request, replies) = ControlRequest::new(method, params);
        self.tx.send(request).expect("the app holds the control channel");
        replies
    }

    /// A control request, then its [`REQUEST_FRAMES`] frames, less the ones skipped while the app
    /// waits. The reply, whole.
    pub fn request(&mut self, method: &str, params: Value) -> Value {
        let replies = self.post(method, params);
        let (mut reply, mut idle, mut left) = (None, 0, REQUEST_FRAMES);
        while left > 0 {
            self.frames(1);
            left -= 1;
            reply = reply.or_else(|| replies.try_recv().ok());
            let unasked = self.unasked_frames();
            idle = if reply.is_some() && unasked > 0 { idle + 1 } else { 0 };
            if idle == IDLE_FRAMES {
                // The last frame always runs, at the time it would have.
                let skipped = unasked.min(left.saturating_sub(1));
                self.clock += f64::from(self.step) * skipped as f64;
                left -= skipped;
                idle = 0;
            }
        }
        reply.expect("the reply comes within the request's frames")
    }

    /// The frames before the next one the app asked for: none while it asks for one at once.
    fn unasked_frames(&self) -> usize {
        let next = self.wakes.iter().copied().fold(f64::INFINITY, f64::min);
        ((next - self.clock) / f64::from(self.step)).ceil() as usize
    }

    /// A control request that must succeed: its result.
    pub fn send(&mut self, method: &str, params: Value) -> Value {
        let reply = self.request(method, params);
        assert_eq!(reply["ok"], true, "{method}: {reply}");
        reply["result"].clone()
    }

    pub fn run(&mut self, command: &str, params: Value) -> Value {
        self.send("engine.execute", json!({"command": command, "params": params}))
    }

    pub fn app(&self) -> &LoopcraftApp {
        self.h.state()
    }

    /// Whether a control keyed `id` is in the access tree.
    pub fn has(&self, id: &str) -> bool {
        !self.tree().find_key(id).is_empty()
    }

    /// The bounds of the control keyed `id`: of the last node with that key, the one painted last.
    pub fn rect(&self, id: &str) -> Rect {
        let tree = self.tree();
        let found = tree.find_key(id).into_iter().rev().find_map(|node| tree.bounds_of(node));
        found.unwrap_or_else(|| panic!("no control '{id}' on screen ({})", self.app().status))
    }

    pub fn click(&mut self, id: &str) {
        self.send("ui.click", json!({"id": id}));
    }

    pub fn double_click(&mut self, id: &str) {
        self.send("ui.click", json!({"id": id, "double": true}));
    }

    pub fn click_at(&mut self, at: Pos2, extra: Value) {
        let mut params = json!({"x": at.x, "y": at.y});
        for (key, value) in extra.as_object().into_iter().flatten() {
            params[key] = value.clone();
        }
        self.send("ui.click", params);
    }

    pub fn drag(&mut self, from: Pos2, to: Pos2) {
        self.send("ui.drag", json!({"from": [from.x, from.y], "to": [to.x, to.y]}));
    }

    pub fn key(&mut self, key: &str) {
        self.send("ui.key", json!({"key": key}));
    }

    pub fn text(&mut self, text: &str) {
        self.send("ui.text", json!({"text": text}));
    }

    /// Right-clicks `at` and picks `item` of the menu `menu` that opens.
    pub fn pick(&mut self, at: Pos2, menu: &str, item: &str) {
        self.click_at(at, json!({"button": "secondary"}));
        // An entry of a submenu: its parent opens first.
        if let Some((parent, _)) = item.split_once('.') {
            self.click(&format!("{menu}.{parent}"));
        }
        self.click(&format!("{menu}.{item}"));
    }

    /// The keys that start with `prefix`, each once, in the order the access tree reports them. A
    /// key whose node a scroll area cuts is listed too (`click` scrolls it in first); whether it
    /// is cut is [`AccessTree::clipped`] over [`Rig::tree`].
    pub fn keys(&self, prefix: &str) -> Vec<String> {
        let tree = self.tree();
        let mut keys: Vec<String> = Vec::new();
        for key in tree.keys().into_iter().filter_map(|node| tree.key_of(node)).filter(|key| key.starts_with(prefix)) {
            if !keys.iter().any(|seen| seen == key) {
                keys.push(key.to_owned());
            }
        }
        keys
    }

    /// The key of the control with keyboard focus; `None` when the focused node has no key.
    pub fn focused(&self) -> Option<String> {
        let tree = self.tree();
        tree.key_of(tree.focused_key()).map(str::to_owned)
    }

    /// The shapes the last frame painted, each with its clip, those of a replayed view among them.
    pub fn painted(&self) -> Vec<egui::epaint::ClippedShape> {
        fn unpack(painted: &egui::epaint::ClippedShape, out: &mut Vec<egui::epaint::ClippedShape>) {
            let egui::Shape::PaintChunk(parts) = &painted.shape else { return out.push(painted.clone()) };
            for part in parts.iter() {
                unpack(&egui::epaint::ClippedShape { clip_rect: part.clip_rect.intersect(painted.clip_rect), ..part.clone() }, out);
            }
        }
        let mut out = Vec::new();
        self.h.output().shapes.iter().for_each(|painted| unpack(painted, &mut out));
        out
    }

    /// The colour of the last filled box painted at `at`.
    pub fn fill_at(&self, at: Pos2) -> Option<egui::Color32> {
        fn fill(shape: &egui::Shape, at: Pos2) -> Option<egui::Color32> {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().rev().find_map(|shape| fill(shape, at)),
                egui::Shape::Rect(rect) if rect.rect.contains(at) && rect.fill.a() > 0 => Some(rect.fill),
                _ => None,
            }
        }
        self.painted().iter().rev().filter(|shape| shape.clip_rect.contains(at)).find_map(|shape| fill(&shape.shape, at))
    }

    /// The value the control `key` tells (what a screen reader reads of it), of the last node with
    /// that key.
    pub fn value(&self, key: &str) -> Option<String> {
        let tree = self.tree();
        tree.find_key(key).into_iter().rev().find_map(|node| tree.value_of(node)).map(str::to_owned)
    }

    /// Text shown in the desk's hint well in the last rendered frame.
    pub fn rendered_hint(&self) -> String {
        self.value("hint").expect("the desk shows its hint well")
    }

    /// How many nodes the access tree reports.
    pub fn nodes(&self) -> usize {
        self.tree().node_count()
    }

    /// The scripted file service the app was given: a test queues the answer to a pick on it
    /// before the step that asks, and a pick nobody answered is cancelled.
    pub fn files(&self) -> &ScriptedFiles {
        &self.files
    }

    /// The root viewport's access tree of the last frame, for what the reads above do not cover
    /// (whether a node is clipped, its role, the bounds of every node of a key).
    pub fn tree(&self) -> AccessTree {
        WindowHost::of(&self.h.ctx).access_tree_view(ViewportId::ROOT).expect("the rig keeps the access tree from its first frame")
    }
}

mod tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;

    const STEP: f32 = 1.0 / 60.0;

    /// The times of the frames of two requests, and those the app waits for: in each of the first
    /// quiet frames it asks once for the waits of one entry of `asks`, in milliseconds.
    fn frames_and_ends(asks: &'static [&'static [u64]]) -> (Vec<f64>, Vec<f64>) {
        let mut rig = Rig::with(Session::default(), STEP);
        rig.frames(60);
        let log = Arc::new(Mutex::new((Vec::new(), Vec::new())));
        let kept = log.clone();
        let asks = Mutex::new(asks.iter());
        rig.h.ctx.on_end_pass(
            "waits",
            Arc::new(move |ui| {
                let (frames, ends) = &mut *kept.lock().unwrap_or_else(PoisonError::into_inner);
                let now = ui.ctx().input(|input| input.time);
                if frames.last() == Some(&now) {
                    return;
                }
                frames.push(now);
                if ui.ctx().has_requested_repaint() {
                    return;
                }
                for wait in asks.lock().unwrap_or_else(PoisonError::into_inner).next().copied().unwrap_or_default() {
                    let wait = Duration::from_millis(*wait);
                    ui.ctx().request_repaint_after(wait);
                    ends.push(now + wait.as_secs_f64());
                }
            }),
        );
        for _ in 0..2 {
            rig.send("ui.widgets", json!({}));
        }
        log.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Each wait asked for once ends on its own frame, with one more after it, whatever the frames
    /// between ask for (nothing, a shorter wait, the same wait again, a frame at once), and in the
    /// next request if it ends there.
    #[test]
    fn a_request_runs_the_frame_a_wait_ends_on_and_the_one_after() {
        const ASKS: [&[&[u64]]; 6] = [&[&[80]], &[&[500]], &[&[200], &[80]], &[&[0, 80], &[0, 80], &[80]], &[&[80, 200]], &[&[0, 100]]];
        for asks in ASKS {
            let (frames, ends) = frames_and_ends(asks);
            assert_eq!(ends.len(), asks.concat().len(), "{asks:?}: every wait was asked for");
            for end in ends {
                let on = frames.iter().position(|at| *at > end - 1e-6).expect("a frame past the wait");
                assert!(frames[on] - end < f64::from(STEP), "{asks:?}: no frame ran at {end}: {frames:?}");
                let after = frames.get(on + 1).expect("a frame after it") - frames[on];
                assert!((after - f64::from(STEP)).abs() < 1e-6, "{asks:?}: no frame followed the one at {end}: {frames:?}");
            }
        }
    }
}
