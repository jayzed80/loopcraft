//! The Drum Pads' own part of its editor window: sixteen pads in four rows of four, numbered from
//! the bottom left, and beside them the sample of the pad that was last touched, with the start
//! and end of what it plays to drag. The knobs under them are that pad's settings, then the kit's.
//!
//! A pad is struck by pressing it: the note goes through [`LoopcraftApp::input_key`], as a key of the
//! typing keyboard does, so it sounds, records and steps like one; the higher on the pad, the
//! harder. A pad lights while a note of it plays. A file dragged out of the browser onto a pad
//! becomes its sample; a right-click has the rest (load, clear, edit, copy, paste, swap).
//! Controls go by the pad's index: `plugin.<target>.pad<n>`, `…pad<n>.<setting>`, `…pad<n>.wave`.

use egui::{Align2, Rect, Sense, Stroke, Ui, pos2, vec2};
use loopcraft_engine::pianoroll::InputSource;
use loopcraft_project::{ClipSource, ParamDesc, Plugin, PluginKind, Project, STEP, drum_pads as dp};
use serde_json::{Value, json};

use crate::theme::{self as t, font};
use crate::{FileDialog, LoopcraftApp, plugin, widgets};

const PAD: egui::Vec2 = vec2(58.0, 44.0);
const GAP: f32 = 4.0;
/// How tall the pads and the sample beside them stand.
pub(crate) const HEIGHT: f32 = 4.0 * PAD.y + 3.0 * GAP;
/// The knobs under the pads: one pad's settings in two rows, then the kit's two.
pub(crate) const ROWS: &[usize] = &[6, 5, 2];
/// How softly the bottom edge of a pad strikes it; its top edge strikes it in full.
const SOFTEST: f32 = 0.25;

/// The pad the window shows the sample and the settings of: the one last touched.
pub(crate) fn selected(ui: &Ui, tag: &str) -> usize {
    ui.data(|d| d.get_temp::<usize>(egui::Id::unique((tag, "pad")))).unwrap_or(0).min(dp::PADS - 1)
}

/// The parameters the knobs show: the pad's own, then the kit's.
pub(crate) fn shown(pad: usize) -> Vec<usize> {
    (pad * dp::STRIDE..(pad + 1) * dp::STRIDE).chain([dp::MASTER, dp::VELOCITY]).collect()
}

/// A parameter of the kit as its knob has it: a pad's goes by `<tag>.pad<n>.<setting>` and is
/// named without its pad, which the knob stands under.
pub(crate) fn knob(tag: &str, index: usize, d: &ParamDesc) -> (String, ParamDesc) {
    if index >= dp::MASTER {
        return (format!("{tag}.{}", d.id), *d);
    }
    let (setting, name) = (d.id.split_once('_').map_or(d.id, |(_, setting)| setting), d.name.splitn(3, ' ').nth(2).unwrap_or(d.name));
    (format!("{tag}.pad{}.{setting}", index / dp::STRIDE), ParamDesc { name, ..*d })
}

/// The name of the pad `key` plays on `plugin`; `None` on another key, and for another instrument.
pub(crate) fn key_pad(plugin: &Plugin, key: u8) -> Option<String> {
    dp::pad_of(key).filter(|_| plugin.kind == PluginKind::DrumPads).map(|pad| dp::label(plugin, pad))
}

/// The pads of channel `channel` (its id `id`) that sound now, a bit each: those held on a
/// keyboard or a pad, and those a note of the playing pattern or song has under the playhead.
/// shortcut: a clip longer than its pattern shows the pattern's first pass only; follow the loop
/// if kits are ever watched through one.
fn sounding(app: &LoopcraftApp, project: &Project, id: u32) -> u16 {
    let mut lit = app.held.iter().filter(|held| held.1.id() == Some(id)).filter_map(|held| dp::pad_of(held.0)).fold(0u16, |lit, pad| lit | 1 << pad);
    if !app.rolling() {
        return lit;
    }
    let tick = app.transport.tick;
    let mut mark = |pattern: usize, at: f64| {
        let notes = project.patterns.get(pattern).and_then(|pattern| pattern.notes.get(&id));
        for note in notes.into_iter().flatten().filter(|note| !note.muted) {
            // A hit shows for a step at least: most are shorter than a frame takes.
            let from = f64::from(note.start);
            if at >= from
                && at < from + f64::from(note.len.max(STEP))
                && let Some(pad) = dp::pad_of(note.key)
            {
                lit |= 1 << pad;
            }
        }
    };
    if app.session.song_mode {
        for clip in project.clips.iter().filter(|clip| !clip.muted) {
            if let ClipSource::Pattern { index } = clip.source
                && tick >= f64::from(clip.start)
                && tick < f64::from(clip.end())
            {
                mark(index, tick - f64::from(clip.start) + f64::from(clip.offset));
            }
        }
    } else {
        mark(app.session.pattern, tick);
    }
    lit
}

/// The pads and the selected pad's sample, in `rect`, for the kit `plugin` of channel `channel`.
pub(crate) fn section(app: &mut LoopcraftApp, ui: &mut Ui, rect: Rect, channel: usize, plugin: &Plugin, tag: &str) {
    let p = ui.painter().clone();
    let project = app.session.project.clone();
    let lit = sounding(app, &project, project.channels.get(channel).map_or(0, |c| c.id));
    let (chosen, copied_at, struck_at) = (selected(ui, tag), egui::Id::unique((tag, "copied")), egui::Id::unique((tag, "struck")));
    let copied = ui.data(|d| d.get_temp::<usize>(copied_at));
    let names: Vec<String> = (0..dp::PADS).map(|pad| dp::label(plugin, pad)).collect();
    // What the pointer does this frame: the pad it holds down and how hard, the pad it touched, and what a menu asked for.
    let (mut struck, mut touched, mut asked): (Option<(u8, f32)>, Option<usize>, Option<(&'static str, Value)>) = (None, None, None);
    // To the keyboard the pads are one Tab stop: the arrows go from pad to pad, Enter and Space strike.
    let grid = egui::Id::unique((tag, "pads"));
    let keyed = ui.input(|i| i.key_down(egui::Key::Enter) || i.key_down(egui::Key::Space));
    for (pad, name) in names.iter().enumerate() {
        // Numbered from the bottom left, row by row, as drum pads are.
        let at = vec2((pad % 4) as f32 * (PAD.x + GAP), (3 - pad / 4) as f32 * (PAD.y + GAP));
        let (face, base, id) = (Rect::from_min_size(rect.min + at, PAD), pad * dp::STRIDE, format!("{tag}.pad{pad}"));
        let loaded = plugin.samples.get(pad).is_some_and(|file| !file.is_empty());
        let hint = format!("{name}: press to play it (the higher, the harder), right-click for its menu, drop a file on it to load");
        let resp = widgets::hit(app, ui, &id, face, Sense::click(), &hint);
        app.focus.cell(ui, resp.id, crate::focus::Cell::at(grid, pad % 4, 3 - pad / 4).stop(grid));
        let pointed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        // Struck from the keyboard (or by assistive technology) it sounds as a pad pressed at its
        // middle does, for as long as the key is held.
        let pressed = !pointed && (resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary) || resp.has_focus() && keyed);
        let down = pointed || pressed;
        if let Some(pos) = resp.interact_pointer_pos().filter(|_| pointed).or(pressed.then(|| face.center())) {
            let height = ((face.bottom() - pos.y) / face.height()).clamp(0.0, 1.0);
            struck = Some((dp::key_of(pad), SOFTEST + (1.0 - SOFTEST) * height));
        }
        if pressed {
            // (The key coming up is seen in a frame of its own.)
            ui.ctx().request_repaint();
        }
        if down || resp.secondary_clicked() {
            touched = Some(pad);
        }
        let on = lit & (1 << pad) != 0 || down;
        widgets::button_face(&p, face, &resp, if on { t::LED() } else { t::BUTTON() }, false);
        let ink = match (on, loaded && plugin.get(base + dp::MUTE) < 0.5) {
            (true, _) => t::TEXT_DARK(),
            (false, true) => t::TEXT(),
            (false, false) => t::TEXT_DIM(),
        };
        let inside = p.with_clip_rect(face.shrink(3.0));
        inside.text(face.left_top() + vec2(5.0, 4.0), Align2::LEFT_TOP, (pad + 1).to_string(), t::display(10.0), ink);
        if loaded {
            // From the left: a name too long for its pad loses its end, not both ends.
            inside.text(face.left_bottom() + vec2(5.0, -6.0), Align2::LEFT_BOTTOM, name, font(10.5), ink);
        }
        let group = plugin.get(base + dp::CHOKE) as usize;
        if group > 0 {
            inside.text(face.right_top() + vec2(-5.0, 4.0), Align2::RIGHT_TOP, format!("C{group}"), font(9.0), if on { t::TEXT_DARK() } else { t::ACCENT() });
        }
        let offered = app.drag.is_some() && ui.rect_contains_pointer(face) && app.offer_drop(|payload| payload.on_pad(channel, pad));
        if pad == chosen || offered {
            p.rect_stroke(face, 3.0, Stroke::new(1.5, t::ACCENT()), egui::StrokeKind::Inside);
        }
        resp.context_menu(|ui| {
            let (menu, here) = (format!("{id}.menu"), |extra: Value| {
                let mut params = json!({"channel": channel, "pad": pad});
                for (key, value) in extra.as_object().into_iter().flatten() {
                    params[key] = value.clone();
                }
                params
            });
            if widgets::menu_item(app, ui, &menu, "load", "Load…", true)
                && let Some(path) = app.pick(FileDialog::ImportAudio)
            {
                asked = Some(("pads.load", here(json!({"path": path}))));
            }
            if widgets::menu_item(app, ui, &menu, "clear", "Clear", true) {
                asked = Some(("pads.clear", here(json!({}))));
            }
            if widgets::menu_item(app, ui, &menu, "edit", "Edit sample…", loaded) {
                asked = Some(("audio.edit", here(json!({}))));
            }
            ui.separator();
            if widgets::menu_item(app, ui, &menu, "copy", "Copy pad", true) {
                ui.data_mut(|d| d.insert_temp(copied_at, pad));
            }
            if widgets::menu_item(app, ui, &menu, "paste", "Paste pad", copied.is_some()) {
                asked = Some(("pads.copy", json!({"channel": channel, "from": copied, "to": pad})));
            }
            let swap = widgets::sub_menu(ui, "Swap with", |ui| {
                for (other, name) in names.iter().enumerate().filter(|(other, _)| *other != pad) {
                    if widgets::menu_item(app, ui, &menu, &format!("swap.{other}"), &format!("{}  {name}", other + 1), true) {
                        asked = Some(("pads.swap", json!({"channel": channel, "a": pad, "b": other})));
                    }
                }
            });
            widgets::submenu(app, ui, &format!("{menu}.swap"), "Swap with", &swap);
        });
    }
    if let Some(pad) = touched {
        ui.data_mut(|d| d.insert_temp(egui::Id::unique((tag, "pad")), pad));
    }
    // The pad under the pointer is a held key: it goes down once and comes up when let go.
    let was = ui.data(|d| d.get_temp::<u8>(struck_at));
    if was != struck.map(|(key, _)| key) {
        if let Some(key) = was {
            app.input_key(InputSource::Pad, key, false, None);
        }
        ui.data_mut(|d| d.remove::<u8>(struck_at));
        if let Some((key, vel)) = struck {
            // A key plays the selected channel: the kit is that, from here on.
            if app.session.channel != channel {
                app.exec("channel.select", json!({"channel": channel}));
            }
            app.input_key(InputSource::Pad, key, true, Some(vel));
            ui.data_mut(|d| d.insert_temp(struck_at, key));
        }
    }
    if let Some((command, params)) = asked {
        app.exec(command, params);
    }
    let beside = Rect::from_min_max(pos2(rect.left() + 4.0 * (PAD.x + GAP) + GAP, rect.top()), rect.max);
    sample(app, ui, beside, channel, plugin, (touched.unwrap_or(chosen), tag));
}

/// The sample of pad `pad` in `wave`: what the pad plays of it between its start and end, whose
/// handles a drag moves ([`plugin::wave_handles`]); a click elsewhere loads a file.
fn sample(app: &mut LoopcraftApp, ui: &mut Ui, wave: Rect, channel: usize, plugin: &Plugin, (pad, tag): (usize, &str)) {
    let (p, base, id) = (ui.painter().clone(), pad * dp::STRIDE, format!("{tag}.pad{pad}.wave"));
    let file = plugin.samples.get(pad).map_or("", String::as_str);
    let resp = widgets::hit(app, ui, &id, wave, Sense::click(), "The pad's sample: drag its start (S) or its end (E); click to load an audio file");
    widgets::lcd(&p, wave, "", 10.0, t::TEXT(), Align2::LEFT_TOP);
    let inner = wave.shrink(3.0);
    let (a, b) = (plugin.get(base + dp::START), plugin.get(base + dp::END));
    let buf = app.session.sample(file).cloned();
    match &buf {
        Some(buf) => {
            plugin::waveform_from(&p, inner, buf, plugin.get(base + dp::REVERSE) >= 0.5);
            let x = |fraction: f32| inner.left() + inner.width() * fraction;
            for (from, to) in [(0.0, a.min(b)), (a.max(b), 1.0)] {
                p.rect_filled(Rect::from_min_max(pos2(x(from), inner.top()), pos2(x(to), inner.bottom())), 0.0, t::INSET_DARK().gamma_multiply(0.8));
            }
        }
        None => {
            let hint = if file.is_empty() { "Click to load a sample,\nor drop one on a pad" } else { "Sample not found:\nclick to replace" };
            p.text(wave.center(), Align2::CENTER_CENTER, hint, font(11.0), t::TEXT_DIM());
        }
    }
    let title = format!("{}  {}", pad + 1, std::path::Path::new(file).file_name().and_then(|name| name.to_str()).unwrap_or(""));
    p.with_clip_rect(inner).text(wave.left_top() + vec2(5.0, 3.0), Align2::LEFT_TOP, title, font(10.0), t::ACCENT());
    if resp.clicked()
        && let Some(path) = app.pick(FileDialog::ImportAudio)
    {
        app.exec("pads.load", json!({"channel": channel, "pad": pad, "path": path}));
    }
    if buf.is_some() {
        let handles = [
            plugin::Handle { param: base + dp::START, name: "start", letter: "S", before: false, accent: false },
            plugin::Handle { param: base + dp::END, name: "end", letter: "E", before: true, accent: false },
        ];
        plugin::wave_handles(app, ui, &id, inner, plugin::Place::Channel(channel), plugin, &handles);
    }
    // A pad's sample opens in the audio editor, as a sampler's does.
    let edit = Rect::from_min_size(wave.right_top() + vec2(-46.0, 4.0), vec2(42.0, 18.0));
    let hint = "Open the pad's sample in the audio editor: trim, fade, reverse, normalise…";
    if buf.is_some() && widgets::text_button(app, ui, &format!("{tag}.pad{pad}.edit"), edit, "Edit", false, hint) {
        app.exec("audio.edit", json!({"channel": channel, "pad": pad}));
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_dsp::AudioBuffer;
    use loopcraft_engine::Session;

    use super::*;
    use crate::PluginTarget;
    use crate::rig::Rig;

    /// The app with a kit as its last channel, `kick` on its first pad and `hat` on its fourth, its window open.
    fn rig() -> (Rig, usize, String) {
        let mut session = Session::default();
        for name in ["kick", "hat", "snare"] {
            session.add_sample(name, AudioBuffer { sample_rate: 8000, channels: vec![(0..800).map(|i| (i as f32 * 0.1).sin() * 0.5).collect()] });
        }
        session.execute("channel.add", &json!({"kind": "drum-pads"})).unwrap();
        for (pad, path) in [(0, "kick"), (3, "hat")] {
            session.execute("pads.load", &json!({"pad": pad, "path": path})).unwrap();
        }
        let (channel, id) = (session.channel, session.project.channels[session.channel].id);
        session.execute("channel.select", &json!({"channel": 0})).unwrap();
        let mut rig = Rig::with(session, 1.0 / 60.0);
        rig.h.state_mut().open_plugin(PluginTarget::Channel(id));
        rig.frames(3);
        (rig, channel, format!("plugin.Channel({channel})"))
    }

    fn kit(rig: &Rig, channel: usize) -> Plugin {
        rig.app().session.project.channels[channel].plugin.clone()
    }

    #[test]
    fn pads_are_struck_selected_and_edited_from_their_window() {
        let (mut rig, channel, tag) = rig();
        // Sixteen pads from the bottom left, the first pad's knobs and the kit's under them.
        assert!((0..16).all(|pad| rig.has(&format!("{tag}.pad{pad}"))) && !rig.has(&format!("{tag}.pad16")));
        let (first, fifth, fourth) = (rig.rect(&format!("{tag}.pad0")), rig.rect(&format!("{tag}.pad4")), rig.rect(&format!("{tag}.pad3")));
        assert!(fifth.center().y < first.center().y && fifth.center().x == first.center().x && fourth.center().x > first.center().x);
        for knob in ["pad0.level", "pad0.choke", "pad0.mute", "level", "velocity", "pad0.wave", "pad0.edit"] {
            assert!(rig.has(&format!("{tag}.{knob}")), "{knob}");
        }
        assert!(!rig.has(&format!("{tag}.pad1_level")) && !rig.has(&format!("{tag}.pad3.level")));

        // Pressing a pad holds its key on the kit's channel, harder the higher; letting go lets it go.
        let mut press = |at: egui::Pos2| {
            let done = rig.post("ui.drag", json!({"from": [at.x, at.y], "to": [at.x + 2.0, at.y]}));
            rig.frames(5);
            let held = rig.app().held.clone();
            rig.frames(20);
            assert!(done.try_recv().unwrap()["ok"] == true && rig.app().held.is_empty());
            (held.len(), held[0].0, held[0].1.index(&rig.app().session.project), held[0].3.unwrap())
        };
        let hard = press(fourth.center_top() + vec2(0.0, 2.0));
        assert!((hard.0, hard.1, hard.2) == (1, 63, Some(channel)) && hard.3 > 0.9, "{hard:?}");
        assert!(press(fourth.center_bottom() - vec2(0.0, 2.0)).3 < 0.35);
        assert_eq!(rig.app().session.channel, channel, "the kit is the selected channel from then on");
        // The pad that was touched is the one the knobs and the sample are of.
        assert!(rig.has(&format!("{tag}.pad3.level")) && rig.has(&format!("{tag}.pad3.wave")) && !rig.has(&format!("{tag}.pad0.level")));
        rig.run("channel.param", json!({"channel": channel, "param": "pad4_tune", "value": 5}));
        rig.double_click(&format!("{tag}.pad3.tune"));
        assert_eq!(kit(&rig, channel).get(3 * dp::STRIDE + dp::TUNE), 0.0, "a knob goes back to its default");

        // The start and end are dragged on the sample: the nearer one follows.
        let wave = rig.rect(&format!("{tag}.pad3.wave"));
        rig.drag(wave.left_center() + vec2(8.0, 0.0), wave.center() - vec2(wave.width() / 4.0, 0.0));
        rig.drag(wave.right_center() - vec2(8.0, 0.0), wave.center() + vec2(wave.width() / 4.0, 0.0));
        let (start, end) = (kit(&rig, channel).get(3 * dp::STRIDE + dp::START), kit(&rig, channel).get(3 * dp::STRIDE + dp::END));
        assert!((start - 0.25).abs() < 0.03 && (end - 0.75).abs() < 0.03, "{start} to {end}");

        // The menu: copy the pad to another, swap two, clear one, open one in the audio editor.
        let menu = |pad: usize| format!("{tag}.pad{pad}.menu");
        rig.pick(fourth.center(), &menu(3), "copy");
        let ninth = rig.rect(&format!("{tag}.pad8")).center();
        rig.pick(ninth, &menu(8), "paste");
        let now = kit(&rig, channel);
        assert_eq!((now.samples[8].as_str(), now.get(8 * dp::STRIDE + dp::START)), ("hat", start));
        rig.pick(first.center(), &menu(0), "swap.8");
        let now = kit(&rig, channel);
        assert_eq!((now.samples[0].as_str(), now.samples[8].as_str(), now.get(dp::START), now.get(8 * dp::STRIDE + dp::START)), ("hat", "kick", start, 0.0));
        rig.pick(first.center(), &menu(0), "clear");
        assert_eq!((kit(&rig, channel).samples[0].as_str(), kit(&rig, channel).get(dp::START)), ("", 0.0));
        rig.pick(fourth.center(), &menu(3), "edit");
        let editor = rig.app().session.view.audio_editor.clone();
        assert_eq!((editor.channel, editor.pad), (Some(rig.app().session.project.channels[channel].id), 3));
        assert!(rig.has("audioedit.fit"), "the audio editor is open on the pad's sample");
    }

    #[test]
    fn the_pads_are_one_tab_stop_walked_by_the_arrows_and_struck_by_enter() {
        let (mut rig, channel, tag) = rig();
        let on = |rig: &Rig| (0..dp::PADS).find(|pad| rig.h.ctx.memory(|m| m.focused()) == Some(egui::Id::unique(format!("{tag}.pad{pad}"))));
        rig.h.ctx.memory_mut(|m| m.request_focus(egui::Id::unique(format!("{tag}.pad0"))));
        rig.frames(3);
        // Right is the pad beside it, Up the one above (four on); at the edge an arrow stays.
        for (key, pad) in [("ArrowRight", 1), ("ArrowUp", 5), ("ArrowLeft", 4), ("ArrowLeft", 4), ("ArrowDown", 0), ("ArrowDown", 0), ("ArrowUp", 4)] {
            rig.key(key);
            assert_eq!(on(&rig), Some(pad), "{key}");
        }
        // Enter strikes the pad for as long as it is held: a key of the kit's channel goes down and comes up.
        rig.send("ui.key", json!({"key": "Enter", "action": "down"}));
        let held = rig.app().held.clone();
        assert!(held.len() == 1 && (held[0].0, held[0].1.index(&rig.app().session.project)) == (dp::key_of(4), Some(channel)), "{held:?}");
        rig.send("ui.key", json!({"key": "Enter", "action": "up"}));
        assert!(rig.app().held.is_empty());
        // A tap is a strike too, and the pad struck is the one the knobs are of.
        rig.key("Space");
        assert!(rig.app().held.is_empty() && rig.has(&format!("{tag}.pad4.level")) && rig.app().session.channel == channel);
        // Tab leaves the sixteen pads in one press.
        rig.key("Tab");
        assert_eq!(on(&rig), None);
        assert!(rig.h.ctx.memory(|m| m.focused()).is_some(), "the keyboard went on to the next control");
    }

    #[test]
    fn a_kit_names_its_keys_and_takes_files_dropped_on_it() {
        let (rig, channel, _) = rig();
        let plugin = kit(&rig, channel);
        assert_eq!(
            (key_pad(&plugin, 60).as_deref(), key_pad(&plugin, 61).as_deref(), key_pad(&plugin, 63).as_deref()),
            (Some("kick"), Some("Pad 2"), Some("hat"))
        );
        assert!(key_pad(&plugin, 59).is_none() && key_pad(&plugin, 76).is_none() && key_pad(&Plugin::new(PluginKind::Sampler), 60).is_none());
        // A knob of a pad is named without it; the kit's own are as they are.
        let params = PluginKind::DrumPads.params();
        let (id, named) = knob("plugin.X", 2 * dp::STRIDE + dp::CHOKE, &params[2 * dp::STRIDE + dp::CHOKE]);
        assert_eq!(
            (id.as_str(), named.name, knob("plugin.X", dp::VELOCITY, &params[dp::VELOCITY]).0.as_str()),
            ("plugin.X.pad2.choke", "Choke", "plugin.X.velocity")
        );
        assert_eq!(shown(15).len(), ROWS.iter().sum::<usize>());
        // An audio file from the browser: on a pad it is that pad's, on the kit's row of the rack the first free pad's.
        let (audio, font) = (crate::DragPayload::File("snare".into(), "audio".into()), crate::DragPayload::File("keys.sf2".into(), "soundfont".into()));
        assert_eq!(audio.on_pad(channel, 5), Some(("pads.load", json!({"channel": channel, "pad": 5, "path": "snare"}))));
        assert!(font.on_pad(channel, 5).is_none() && audio.loads_into(PluginKind::DrumPads) && !font.loads_into(PluginKind::DrumPads));
        let (mut rig, on_rack) = (rig, audio.on_rack(Some(channel), 0).unwrap());
        rig.run(on_rack.0, on_rack.1);
        assert_eq!(kit(&rig, channel).samples, ["kick", "snare", "", "hat"]);
    }
}
