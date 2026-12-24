//! What the desk bar keeps of the engine from frame to frame: the load well's readings of the audio
//! thread's load, the memory the app held when it last looked, and whether the well shows the
//! voices and rates instead of the load. All of it is read off the audio thread, from the snapshot
//! of the renderer a frame takes anyway; `desk.rs` draws it.

/// The readings the load graph keeps, one column each, and how far apart they are taken.
pub const READINGS: usize = 30;
const EVERY_SECS: f64 = 0.5;
/// Above this share of its time the audio thread is close to dropping out: the warning tone.
pub const WARN: f32 = 0.8;

/// What the load well keeps from frame to frame.
pub(crate) struct LoadMeter {
    /// The last readings of the load, oldest first.
    readings: Vec<f32>,
    /// When the last was taken (on egui's clock), and the memory the app held then, in MB.
    taken: f64,
    memory: Option<f64>,
    /// The well shows the voices, the sample rate and the frame rate instead of the load.
    pub details: bool,
}

impl Default for LoadMeter {
    fn default() -> Self {
        LoadMeter { readings: Vec::with_capacity(READINGS), taken: f64::NEG_INFINITY, memory: None, details: false }
    }
}

impl LoadMeter {
    /// Keeps `load` as the newest reading; the oldest goes once there are [`READINGS`].
    pub fn push(&mut self, load: f32) {
        if self.readings.len() == READINGS {
            self.readings.remove(0);
        }
        self.readings.push(load);
    }

    /// Takes a reading of `load`, and of the memory, when [`EVERY_SECS`] have passed since the last.
    /// A second pass of a frame reads the same `now`, so it takes no second reading.
    pub(crate) fn sample(&mut self, now: f64, load: f32) {
        if now - self.taken >= EVERY_SECS {
            self.taken = now;
            self.push(load);
            self.memory = loopcraft_engine::memory_mb();
        }
    }

    /// The last readings, oldest first: what the load graph draws.
    pub fn readings(&self) -> &[f32] {
        &self.readings
    }

    /// When the last reading was taken, on egui's clock.
    pub(crate) fn taken(&self) -> f64 {
        self.taken
    }

    /// The memory the app held at the last reading, in MB; `None` where the platform does not say.
    pub(crate) fn memory(&self) -> Option<f64> {
        self.memory
    }
}

/// A master pitch as it reads: `+35 cents`, `-700 cents`, `0 cents`.
pub(crate) fn cents(cents: f32) -> String {
    if cents == 0.0 { "0 cents".into() } else { format!("{cents:+.0} cents") }
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use loopcraft_engine::Session;
    use serde_json::json;

    use crate::rig::Rig;

    #[test]
    fn both_master_peaks_are_visible_between_the_scope_and_the_load_bar() {
        let plain = Rig::sized(Session::default(), 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, |app| app);
        check_monitor(&plain);

        // Integrated window controls also consume room on the desk. A four-digit position
        // must leave both channels visible with the same default project as the snapshot.
        let mut session = Session::default();
        session.execute("file.openDemo", &json!({})).unwrap();
        let mut framed = Rig::sized(session, 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, |app| app.with_custom_chrome());
        check_monitor(&framed);
        framed.run("transport.seek", json!({"tick": loopcraft_project::STEP * 16 * 999}));
        framed.frames(3);
        check_monitor(&framed);

        // After the monitor gives way to a narrower desktop, both lanes must get their
        // width back on the wide desk, including after the layout has settled.
        framed.set_size(vec2(1024.0, 600.0));
        framed.frames(3);
        framed.set_size(vec2(1600.0, 900.0));
        framed.frames(4);
        check_monitor(&framed);
    }

    fn check_monitor(rig: &Rig) {
        let position = rig.rect("transport.position");
        let scope = rig.rect("monitor.scope");
        assert!(position.right() <= scope.left() && scope.is_positive(), "{position:?} {scope:?}");
        let load = rig.rect("monitor.load.bar");
        let left = rig.rect("monitor.peak.left");
        let right = rig.rect("monitor.peak.right");
        assert_eq!(left.x_range(), right.x_range(), "the stereo lanes share a scale");
        for lane in [left, right] {
            assert!(lane.width() > lane.height(), "the lane needs room to show a horizontal reading: {lane:?}");
            assert!(lane.is_positive() && scope.right() <= lane.left() && lane.right() <= load.left(), "{scope:?} {lane:?} {load:?}");
        }
        assert!(left.bottom() <= right.top(), "{left:?} {right:?}");
        assert!(left.center().y < scope.center().y && scope.center().y < right.center().y, "{left:?} {right:?} around {scope:?}");
    }

    #[test]
    fn the_options_bar_keeps_the_load_toggle_when_memory_is_unavailable() {
        fn visible_text(shape: &egui::Shape, visible: egui::Rect) -> bool {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| visible_text(shape, visible)),
                egui::Shape::Text(text) => visible.contains(text.visual_bounding_rect().center()),
                _ => false,
            }
        }

        let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, |app| app);
        // Like the browser, use the options bar without integrated chrome and no memory reading.
        let app = rig.h.state_mut();
        app.load_meter.memory = None;
        app.load_meter.taken = app.now;
        rig.frames(1);
        let load = rig.rect("monitor.load");
        let memory = rig.rect("monitor.memory");
        assert!(memory.is_positive() && load.contains_rect(memory), "the whole well is the toggle: {load:?} {memory:?}");
        let undo = rig.rect("edit.undo");
        assert!(rig.has("monitor.graph"), "history missing between memory and Undo: {load:?} {memory:?} {undo:?}");
        let graph = rig.rect("monitor.graph");
        assert!(load.contains_rect(graph) && graph.bottom() <= memory.top() && load.right() <= undo.left(), "{load:?} {graph:?} {memory:?} {undo:?}");
        // A clipped well still exposed its controls to assistive technology. Verify the actual text too.
        for area in [load, memory] {
            assert!(
                rig.painted().iter().any(|shape| visible_text(&shape.shape, area.intersect(shape.clip_rect))),
                "the monitor shows text in {area:?}, with load {load:?}, memory {memory:?}, graph {graph:?}, undo {undo:?}"
            );
        }
        rig.click("monitor.load");
        assert!(rig.app().load_meter.details && !rig.has("monitor.memory"));
    }

    #[test]
    fn the_load_readouts_share_one_toggle_and_give_up_the_hint_on_leave() {
        for chrome in [false, true] {
            let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, move |app| if chrome { app.with_custom_chrome() } else { app });
            let app = rig.h.state_mut();
            app.load_meter.memory = Some(218.0);
            app.load_meter.taken = app.now;
            rig.frames(1);
            let memory = rig.rect("monitor.memory");
            let load = rig.rect("monitor.load");
            assert!(memory.height() <= 0.5 * load.height() && load.contains_rect(memory), "memory and unit should share one line: {memory:?}, {load:?}");
            for id in ["monitor.graph", "monitor.memory", "monitor.load.bar"] {
                let at = rig.rect(id).center();
                rig.send("ui.move", json!({"x":at.x,"y":at.y}));
                rig.frames(3);
                assert!(rig.rendered_hint().starts_with("Engine load"), "{id}, chrome {chrome}: {}", rig.rendered_hint());
                let away = rig.rect("transport.tempo").center();
                rig.send("ui.move", json!({"x":away.x,"y":away.y}));
                rig.frames(2);
                assert!(!rig.rendered_hint().starts_with("Engine load"));
                rig.click_at(at, json!({}));
                rig.frames(2);
                assert!(rig.app().load_meter.details && !rig.has("monitor.memory"), "{id}, chrome {chrome}");
                rig.click("monitor.load");
                assert!(!rig.app().load_meter.details && rig.has("monitor.memory"));
            }
            rig.drag(rig.rect("monitor.memory").center(), rig.rect("monitor.graph").center());
            assert!(!rig.app().load_meter.details, "a drag between readouts is not a click");
            rig.send("ui.focus", json!({"id":"monitor.load"}));
            rig.key("Enter");
            assert!(rig.app().load_meter.details);
        }
    }

    /// The load well draws again only when a reading is taken: the frame rate in its description keeps up with that.
    #[test]
    fn the_load_description_follows_the_frame_rate_while_the_load_stands_still() {
        let mut rig = Rig::sized(Session::default(), 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, |app| app);
        // A full graph of equal readings: only the time of the last one tells them apart.
        (0..super::READINGS).for_each(|_| rig.h.state_mut().load_meter.push(0.0));
        rig.run("transport.play", json!({}));
        for (step, reading) in [(1.0 / 60.0, "60 fps"), (1.0 / 30.0, "30 fps")] {
            rig.step = step;
            rig.frames(60);
            let load = rig.send("ui.widgets", json!({"prefix": "monitor.load"}))[0]["value"].as_str().unwrap().to_owned();
            assert!(!rig.app().load_meter.details && load.ends_with(reading), "{load}, at {reading}");
        }
    }

    #[test]
    fn a_slight_master_overload_marks_the_whole_hot_lane_only() {
        struct Peaks;
        impl crate::AudioSettingsHost for Peaks {
            fn master_levels(&self) -> Option<[f32; 2]> {
                Some([1.0, 1.02])
            }
            fn outputs(&self) -> Vec<String> {
                Vec::new()
            }
            fn inputs(&self) -> Vec<String> {
                Vec::new()
            }
            fn apply(&mut self, _: &loopcraft_engine::prefs::Prefs) -> Result<String, String> {
                Ok(String::new())
            }
        }

        let rig = Rig::sized(Session::default(), 1.0 / 60.0, vec2(1600.0, 900.0), 1.0, |mut app| {
            app.attach_audio_settings(Box::new(Peaks));
            app
        });
        // Check well inside the filled portion, away from the short segment over full scale.
        let ink = |key: &str| rig.fill_at(rig.rect(key).center()).unwrap();
        let left = ink("monitor.peak.left");
        let right = ink("monitor.peak.right");
        assert!(left.b() > left.r() && right.r() > right.b(), "full scale {left:?}, over full scale {right:?}");
    }

    #[test]
    fn load_graph_follows_the_renderer_and_keeps_only_recent_readings() {
        let mut rig = Rig::with(Session::default(), 1.0);
        let before = rig.app().load_meter.readings().last().copied();
        rig.app().session.with_renderer(|r| r.load.average = 0.9);
        rig.frames(2);
        let readings = rig.app().load_meter.readings();
        assert!(readings.last().copied() > before);
        let mut meter = super::LoadMeter::default();
        for n in 0..=super::READINGS {
            meter.sample(n as f64, n as f32 / super::READINGS as f32);
            meter.sample(n as f64, 0.0);
        }
        assert_eq!(meter.readings().len(), super::READINGS);
        assert!(meter.readings().iter().all(|&level| level > 0.0));
    }

    #[test]
    fn the_master_pitch_knob_tunes_by_drag_and_resets_on_a_double_click() {
        let mut rig = Rig::with(Session::default(), 0.25);
        let before = rig.value("transport.masterPitch");
        let knob = rig.rect("transport.masterPitch");
        rig.drag(knob.center(), knob.center() - vec2(0.0, 35.0));
        let up = rig.app().session.project.master_pitch;
        assert!(up > 0.0 && up == up.round(), "a drag up tunes up, in whole cents: {up}");
        assert_ne!(rig.value("transport.masterPitch"), before, "the dial reads the new pitch");
        // The whole drag is one undo step.
        rig.run("edit.undo", json!({}));
        assert_eq!((rig.app().session.project.master_pitch, rig.app().session.can_undo()), (0.0, false));
        rig.run("edit.redo", json!({}));
        assert_eq!(rig.app().session.project.master_pitch, up);
        // The reset is the dial's middle, which is no pitch at all.
        rig.double_click("transport.masterPitch");
        assert_eq!(rig.app().session.project.master_pitch, 0.0);
    }
}
