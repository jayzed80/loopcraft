//! The generator windows of the Tools menu: the riff machine and the chord progression tool.
//!
//! Each edits its settings in `Session::view.composer` (so `inspect` shows them) and makes no
//! notes itself: the chord tool runs `tools.chordProgression` when asked to, and the riff
//! machine runs `tools.riffMachine` on every change, under one undo-merge key for the sitting,
//! so what is heard is always what the settings say and Cancel takes all of it back.

use std::fmt::Display;

use craft::ui::buttons::Button;
use craft::ui::choice::{Segmented, SegmentedLook, Switch, SwitchLook};
use craft::ui::contract::{
    Bind, BodyCx, Entry, Gap, LabelScheme, LeastWidth, MemoProps, MemoView, Pad, Props as _, Show as _, ShowContainer as _, SideLabel, Sizing,
};
use craft::ui::display::{Divider, Shade, Text};
use craft::ui::form::{Field, FieldGroup};
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::sections::{DialogRole, FooterButton};
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use egui::Ui;
use loopcraft_engine::composer::{self, Harmony, PROGRESSIONS, RiffParams};
use loopcraft_engine::pianoroll::SCALES;
use serde_json::json;

use crate::LoopcraftApp;
use crate::piano::{NOTE_NAMES, title};
use crate::widgets::{fine, form_choice, form_surface, tool_window};

/// Longest progression typed.
const MAX_TYPED: usize = 96;

/// The composer tool windows, shown in the hub's workspace pass.
pub(crate) fn show(app: &mut LoopcraftApp, ui: &mut egui::Ui) {
    riff(app, ui);
    chords(app, ui);
}

/// What the generators write to, as the footer says it.
fn target(app: &LoopcraftApp) -> String {
    let session = &app.session;
    let channel = session.project.channels.get(session.channel).map_or("no channel", |ch| ch.name.as_str());
    let pattern = session.project.patterns.get(session.pattern).map_or("no pattern", |pat| pat.name.as_str());
    format!("Replaces the notes of {channel} in {pattern}")
}

/// What a window's footer buttons said: `Some(true)` to go ahead, `Some(false)` to leave, which
/// Escape and the title's close action say too; `None` while neither happened. `picked` is the
/// index of the button clicked, in the order the buttons were given (go first).
fn answer(picked: Option<usize>, closed: bool) -> Option<bool> {
    match picked {
        Some(0) => Some(true),
        Some(_) => Some(false),
        None => closed.then_some(false),
    }
}

/// The footer buttons of a generator window: `go` and `leave` are each a caption and a hint. The
/// go button never closes the window itself: a generator that cannot write stays open on the
/// reason, and the caller ends the sitting when it did.
fn buttons(go: (&'static str, &'static str), leave: (&'static str, &'static str)) -> [FooterButton; 2] {
    [
        FooterButton::new(go.0, DialogRole::Accept).key("go").stays_open(true).tooltip(go.1),
        FooterButton::new(leave.0, DialogRole::Cancel).key("cancel").tooltip(leave.1),
    ]
}

/// A generator's settings: labels in their own column at the rows' start, each control filling the column after it,
/// a column a dialog's width wide (the window takes its size from its content, so the equal cells have room). Where
/// the window is held narrower than that (the riff machine's two columns at a large interface scale), the columns
/// share the room it has.
fn form(name: &'static str) -> FieldGroup {
    FieldGroup::new(name).labels(LabelScheme::Inspector).sizing(Sizing::RoleWidthAtMost(LeastWidth::Dialog))
}

/// The inset a generator's settings stand in, over the window's footer.
fn inset(ui: &mut Ui, mut body: impl FnMut(&mut Ui)) {
    fine().surface(form_surface(ui)).pad(Pad::Control).show(ui, |ui, _| body(ui));
}

/// Only the settings inset can replay. The window, current channel and pattern, footer
/// actions and preview commands run independently. A replay never writes to the draft.
#[derive(MemoProps)]
struct FormInputs<'a, K, T> {
    settings: K,
    live_pass: Option<u64>,
    #[memo_props(covered_by = "settings", reason = "the draft starts at the keyed settings and edits are applied outside the view after it runs")]
    draft: &'a mut T,
}

/// Keep dropdown actions live through the release outside the form.
fn live_pass(ui: &Ui) -> Option<u64> {
    let live = crate::widgets::menu_or_modal_open(ui.ctx()) || ui.input(|input| input.pointer.any_released());
    live.then(|| ui.ctx().cumulative_pass_nr())
}

#[derive(MemoProps)]
struct HarmonyFields<'a> {
    root: u8,
    scale: &'a str,
    progression: &'a str,
    octave: u8,
    voicing: &'a str,
    inversion: u8,
    chord_bars: u32,
    velocity: f32,
}

/// Commands can replace the settings of an open window. Destructure both models
/// exhaustively so adding an engine setting requires including it in the key.
fn harmony_fields(h: &Harmony) -> HarmonyFields<'_> {
    let Harmony { root, scale, progression, octave, voicing, inversion, chord_bars, velocity } = h;
    HarmonyFields { root: *root, scale, progression, octave: *octave, voicing, inversion: *inversion, chord_bars: *chord_bars, velocity: *velocity }
}

#[derive(MemoProps)]
struct RiffFields<'a> {
    harmony: HarmonyFields<'a>,
    bars: u32,
    arp: &'a str,
    range: u8,
    step: u32,
    gate: f32,
    flip_time: bool,
    flip_pitch: bool,
    accent: u32,
    humanize: f32,
    seeds: [u32; 3],
    sitting: u64,
}

fn riff_fields(p: &RiffParams, sitting: u64) -> RiffFields<'_> {
    let RiffParams { harmony, bars, arp, range, step, gate, flip_time, flip_pitch, accent, humanize, seed, arp_seed, level_seed } = p;
    RiffFields {
        harmony: harmony_fields(harmony),
        bars: *bars,
        arp,
        range: *range,
        step: *step,
        gate: *gate,
        flip_time: *flip_time,
        flip_pitch: *flip_pitch,
        accent: *accent,
        humanize: *humanize,
        seeds: [*seed, *arp_seed, *level_seed],
        sitting,
    }
}

/// A section's heading. With `dice` (a key and a hint) it has a button that throws them:
/// returns whether that was clicked. The button is `<prefix>.<key>`.
fn section(ui: &mut Ui, prefix: &str, name: &str, dice: Option<(&str, &'static str)>) -> bool {
    let mut thrown = false;
    // The dice stand at the heading's end, the name taking the room before them.
    Row::new().fill_width().show(ui, |ui, _| {
        Text::new(name.to_uppercase()).shade(Shade::Muted).sizing(Sizing::FillWidth).show(ui);
        if let Some((key, hint)) = dice {
            thrown = Button::new("Throw dice").automation_key(format!("{prefix}.{key}")).tooltip(hint).show(ui).clicked();
        }
    });
    thrown
}

/// A row of segments, one per choice (value, caption) with `value` lit. The row is
/// `<prefix>.<key>` and each segment `<prefix>.<key>.<value>`. Returns whether a segment was picked.
fn pick<T>(
    ui: &mut Ui,
    cx: &mut BodyCx<'_>,
    (prefix, key): (&str, &str),
    caption: &'static str,
    value: &mut T,
    choices: &[(T, &'static str)],
    hint: &'static str,
) -> bool
where
    T: Copy + PartialEq + Display + Send + Sync + 'static,
{
    let entries: Vec<Entry<T>> = choices.iter().map(|(choice, name)| Entry::new(*choice, *name).key(choice.to_string())).collect();
    let before = *value;
    let row = Segmented::new(caption, Bind::bound(&mut *value), &entries)
        .look(SegmentedLook::Buttons)
        .sizing(Sizing::FillWidth)
        .automation_key(format!("{prefix}.{key}"))
        .tooltip(hint);
    cx.labelled(ui, key, caption.into(), SideLabel::new(), row);
    *value != before
}

/// [`pick`] over a setting that is a name from a table of (name, caption).
fn pick_name(
    ui: &mut Ui,
    cx: &mut BodyCx<'_>,
    at: (&str, &str),
    caption: &'static str,
    value: &mut String,
    choices: &[(&'static str, &'static str)],
    hint: &'static str,
) {
    let mut name = choices.iter().map(|choice| choice.0).find(|name| *name == value.as_str()).unwrap_or("");
    if pick(ui, cx, at, caption, &mut name, choices, hint) {
        *value = name.to_string();
    }
}

/// A drop-down over `entries` (their values are indices), showing the one at `current`, or
/// `unlisted` when there is none. Returns the entry picked.
fn choose(
    ui: &mut Ui,
    cx: &mut BodyCx<'_>,
    (prefix, key): (&str, &str),
    caption: &'static str,
    (entries, current, unlisted): (Vec<Entry<usize>>, Option<usize>, String),
    hint: &'static str,
) -> Option<usize> {
    let mut at = current.unwrap_or(usize::MAX);
    let before = at;
    let field = Select::new(caption, Bind::bound(&mut at), &entries)
        .look(form_choice(ui))
        .unlisted_label(unlisted)
        .automation_key(format!("{prefix}.{key}"))
        .tooltip(hint);
    cx.labelled(ui, key, caption.into(), SideLabel::new(), field);
    (at != before).then_some(at)
}

/// The rows both generators share: key, scale and progression, then how the chords are laid
/// out. `seed` is the riff machine's: with it the progression has dice to throw.
fn harmony(ui: &mut Ui, cx: &mut BodyCx<'_>, prefix: &str, h: &mut Harmony, seed: Option<&mut u32>) {
    let dice = seed.is_some().then_some(("dice.progression", "Throws another progression"));
    if let (true, Some(seed)) = (section(ui, prefix, "Progression", dice), seed) {
        *seed = composer::roll(*seed);
        h.progression = composer::thrown(*seed).to_string();
    }
    // The key is a row of the twelve notes, as the other choices are.
    let keys: Vec<(u8, &'static str)> = (0..).zip(NOTE_NAMES).collect();
    pick(ui, cx, (prefix, "root"), "Key", &mut h.root, &keys, "The note the scale starts on");
    let scales: Vec<Entry<usize>> = SCALES.iter().enumerate().map(|(n, scale)| Entry::new(n, title(scale.0)).key(scale.0)).collect();
    let current = SCALES.iter().position(|scale| scale.0 == h.scale);
    let picked = choose(ui, cx, (prefix, "scale"), "Scale", (scales, current, title(&h.scale)), "Every note written is in this scale");
    if let Some(scale) = picked.and_then(|n| SCALES.get(n)) {
        h.scale = scale.0.to_string();
    }
    let presets: Vec<Entry<usize>> = PROGRESSIONS.iter().enumerate().map(|(n, preset)| Entry::new(n, preset.0).key(n.to_string())).collect();
    let current = PROGRESSIONS.iter().position(|preset| preset.1 == h.progression.trim());
    let unlisted = if h.progression.trim().is_empty() { "Picked by the dice" } else { "Your own" };
    let picked = choose(ui, cx, (prefix, "preset"), "Progression", (presets, current, unlisted.to_string()), "Well-worn chord progressions");
    if let Some(preset) = picked.and_then(|n| PROGRESSIONS.get(n)) {
        h.progression = preset.1.to_string();
    }
    let typed = TextField::new("Chords", Bind::bound(&mut h.progression))
        .limit(MAX_TYPED)
        .automation_key(format!("{prefix}.progression"))
        .tooltip("The chords by scale degree, 1 to 7, as digits or roman numerals: 1 5 6 4");
    cx.labelled(ui, "progression", "Chords".into(), SideLabel::new(), typed);

    section(ui, prefix, "Chords", None);
    let voicings = [("triad", "Triad"), ("seventh", "Seventh"), ("open", "Open"), ("power", "Power")];
    pick_name(ui, cx, (prefix, "voicing"), "Voicing", &mut h.voicing, &voicings, "Three tones, four, a triad spread wide, or root and fifth");
    let inversions = [(0u8, "Root"), (1, "1st"), (2, "2nd"), (3, "3rd")];
    pick(ui, cx, (prefix, "inversion"), "Inversion", &mut h.inversion, &inversions, "How many of a chord's lowest tones go up an octave");
    let octaves = [(3u8, "3"), (4, "4"), (5, "5"), (6, "6"), (7, "7")];
    pick(ui, cx, (prefix, "octave"), "Octave", &mut h.octave, &octaves, "The octave the chords are built in");
    let lengths = [(1u32, "1 bar"), (2, "2 bars"), (4, "4 bars")];
    pick(ui, cx, (prefix, "chordBars"), "Each chord", &mut h.chord_bars, &lengths, "How long a chord lasts");
    let levels = [(0.5f32, "50%"), (0.65, "65%"), (0.78, "78%"), (0.9, "90%"), (1.0, "100%")];
    pick(ui, cx, (prefix, "velocity"), "Velocity", &mut h.velocity, &levels, "How hard the notes are played");
}

/// Tools ▸ Chord progression tool: Write puts the chords into the selected channel and pattern.
fn chords(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(settings) = app.session.view.composer.chords.as_ref() else { return };
    let mut h = settings.clone();
    let (note, mut open) = (target(app), true);
    let shown = tool_window("chords", "Chord progression", &mut open)
        .footer(|ui, _| {
            Text::new(note.clone()).role(TypeRole::MessageBody).shade(Shade::Muted).show(ui);
        })
        .buttons(buttons(("Write", "Write the chords, as one step to undo"), ("Close", "Close without writing")))
        .show(ui, |ui, _| {
            let inputs = FormInputs { settings: harmony_fields(settings), live_pass: live_pass(ui), draft: &mut h };
            MemoView::new("composer.chords", inputs, |inputs, ui| {
                inset(ui, |ui| {
                    form("Chord progression").show(ui, |ui, cx| harmony(ui, cx, "chords", inputs.draft, None));
                });
            })
            .shown_out_of_view()
            .show(ui);
        });
    let done = answer(shown.output.picked, shown.output.closed.is_some() || !open);
    // A progression that cannot be written keeps the window open on the reason (in the status).
    let close = match done {
        Some(true) => app.exec("tools.chordProgression", json!(h)).is_some(),
        Some(false) => true,
        None => false,
    };
    app.session.view.composer.chords = (!close).then_some(h);
}

/// The riff machine's own half: arpeggio, mirrors, levels and length.
fn riff_rows(ui: &mut Ui, cx: &mut BodyCx<'_>, p: &mut RiffParams) {
    if section(ui, "riff", "Arpeggio", Some(("dice.arp", "Throws another random order of the chord's tones"))) {
        (p.arp, p.arp_seed) = ("random".into(), composer::roll(p.arp_seed));
    }
    let patterns = [("off", "Off"), ("up", "Up"), ("down", "Down"), ("updown", "Up-down"), ("random", "Random")];
    pick_name(ui, cx, ("riff", "arp"), "Pattern", &mut p.arp, &patterns, "Chords played whole, or tone by tone in this order");
    let ranges = [(1u8, "1 octave"), (2, "2"), (3, "3"), (4, "4")];
    pick(ui, cx, ("riff", "range"), "Range", &mut p.range, &ranges, "How many octaves the arpeggio climbs through");
    let steps = [(96u32, "1/4"), (48, "1/8"), (24, "1/16"), (12, "1/32")];
    pick(ui, cx, ("riff", "step"), "Step", &mut p.step, &steps, "The time from one arpeggio note to the next");
    let gates = [(0.25f32, "25%"), (0.5, "50%"), (0.75, "75%"), (1.0, "100%")];
    pick(ui, cx, ("riff", "gate"), "Gate", &mut p.gate, &gates, "How much of its step a note sounds for");

    section(ui, "riff", "Mirror", None);
    // One Flip row: two lamps side by side, each with its caption after it.
    let (flip_time, flip_pitch) = (&mut p.flip_time, &mut p.flip_pitch);
    Field::new("Flip").show(ui, |ui, _| {
        Row::new().fill_width().show(ui, |ui, _| {
            for (key, name, on, hint) in [
                ("flipTime", "In time", &mut *flip_time, "Plays the riff backwards"),
                ("flipPitch", "In pitch", &mut *flip_pitch, "Turns the riff upside down, within the scale"),
            ] {
                Row::new().fill_width().show(ui, |ui, _| {
                    let lamp = Switch::new(Bind::bound(on)).look(SwitchLook::FieldLamp).label(format!("Flip {}", name.to_lowercase()));
                    lamp.automation_key(format!("riff.{key}")).tooltip(hint).show(ui);
                    Text::new(name).show(ui);
                });
            }
        });
    });

    if section(ui, "riff", "Levels", Some(("dice.levels", "Throws other velocities"))) {
        p.level_seed = composer::roll(p.level_seed);
        // Dice thrown at steady levels would show nothing.
        if p.humanize <= 0.0 {
            p.humanize = 0.25;
        }
    }
    let accents = [(0u32, "Off"), (2, "2nd"), (3, "3rd"), (4, "4th"), (8, "8th")];
    pick(ui, cx, ("riff", "accent"), "Accent", &mut p.accent, &accents, "Which steps of a bar are played harder");
    let strays = [(0.0f32, "Off"), (0.1, "10%"), (0.25, "25%"), (0.5, "50%")];
    pick(ui, cx, ("riff", "humanize"), "Randomise", &mut p.humanize, &strays, "How far velocities stray from note to note");

    section(ui, "riff", "Fit", None);
    let lengths = [(1u32, "1 bar"), (2, "2"), (4, "4"), (8, "8"), (16, "16")];
    pick(ui, cx, ("riff", "bars"), "Length", &mut p.bars, &lengths, "The progression goes round until the riff is this long");
}

/// Tools ▸ Riff machine: every change is written at once, into one undo step for the sitting.
fn riff(app: &mut LoopcraftApp, ui: &mut Ui) {
    let Some(shown) = app.session.view.composer.riff.as_ref() else { return };
    let sitting = app.session.view.composer.sitting;
    let mut p = shown.clone();
    let (note, mut open) = (target(app), true);
    let sat = tool_window("riff", "Riff machine", &mut open)
        .footer(|ui, _| {
            Text::new(note.clone()).role(TypeRole::MessageBody).shade(Shade::Muted).show(ui);
        })
        .buttons(buttons(("Accept", "Keep the riff: one step to undo"), ("Cancel", "Take the riff back out and close")))
        .show(ui, |ui, _| {
            let inputs = FormInputs { settings: riff_fields(shown, sitting), live_pass: live_pass(ui), draft: &mut p };
            MemoView::new("composer.riff", inputs, |inputs, ui| {
                inset(ui, |ui| {
                    Row::new().gap(Gap::Item).show(ui, |ui, _| {
                        let RiffParams { harmony: h, seed, .. } = &mut *inputs.draft;
                        form("Progression").show(ui, |ui, cx| harmony(ui, cx, "riff", h, Some(&mut *seed)));
                        Divider::vertical().show(ui);
                        form("Riff").show(ui, |ui, cx| riff_rows(ui, cx, inputs.draft));
                    });
                });
            })
            .shown_out_of_view()
            .show(ui);
        });
    let done = answer(sat.output.picked, sat.output.closed.is_some() || !open);
    let changed = p != *shown;
    let drag = format!("riff{sitting}");
    let write = |app: &mut LoopcraftApp, p: &RiffParams| {
        let mut params = json!(p);
        params["drag"] = json!(drag);
        app.exec("tools.riffMachine", params).is_some()
    };
    match done {
        Some(false) => drop(app.exec("tools.riffMachine", json!({"cancel": true, "drag": drag}))),
        // Accept writes what is shown (into the preview's step, when there is one) and closes;
        // a riff that cannot be written keeps the window open on the reason.
        Some(true) => app.session.view.composer.riff = (!write(app, &p)).then_some(p),
        None if changed => {
            app.session.view.composer.riff = Some(p.clone());
            write(app, &p);
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use loopcraft_engine::Session;

    use super::*;
    use crate::rig::Rig;

    fn rig() -> Rig {
        // Without the browser: what commands ask of it waits process-wide for the first browser
        // to draw, and the browser's own test must be the one to take it.
        let mut session = Session::default();
        session.view.browser = false;
        Rig::with(session, 1.0 / 60.0)
    }

    fn notes(rig: &Rig) -> usize {
        let session = &rig.app().session;
        session.project.patterns[0].notes.get(&session.project.channels[session.channel].id).map_or(0, Vec::len)
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn replayed_forms_follow_commands_and_preview_each_edit_only_once() {
        use craft::behavior::Mixed;
        use craft::ui::testing::{MemoRun, last_pass_memo_runs};

        fn replayed<P>(rig: &Rig) -> bool {
            last_pass_memo_runs(&rig.h.ctx).iter().any(|(name, _, run)| *name == std::any::type_name::<P>() && *run == MemoRun::Replayed)
        }

        let mut rig = rig();
        rig.run("transport.play", json!({}));
        rig.run("tools.riffMachine", json!({}));
        rig.h.state_mut().session.with_renderer(|r| r.render(&mut [0.0; 2048]));
        rig.frames(1);
        assert!(rig.app().transport.playing && replayed::<FormInputs<'_, RiffFields<'_>, RiffParams>>(&rig));
        assert!(!rig.app().session.can_undo());

        rig.set_size(egui::vec2(1100.0, 800.0));
        rig.frames(12);
        assert!(replayed::<FormInputs<'_, RiffFields<'_>, RiffParams>>(&rig));
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, rig.size());
        for key in ["riff.scale", "riff.dice.arp", "riff.go"] {
            let rect = rig.rect(key);
            assert!(rect.is_positive() && screen.contains_rect(rect), "{key} at {rect:?}");
        }

        // An engine command can replace both columns without touching the form.
        rig.run("tools.riffMachine", json!({"progression": "2 5 1", "flip_pitch": true, "arp_seed": 17}));
        assert_eq!(rig.value("riff.progression").as_deref(), Some("2 5 1"));
        let tree = rig.tree();
        let pitch = tree.find_key("riff.flipPitch").into_iter().find_map(|node| tree.toggled_of(node));
        assert_eq!(pitch, Some(Mixed::Same(true)));
        let history = rig.app().session.history();
        rig.click("riff.dice.arp");
        rig.send("ui.move", json!({"id": "transport.play"}));
        assert_eq!(rig.app().session.view.composer.riff.as_ref().unwrap().arp_seed, composer::roll(17));
        rig.click("riff.cancel");
        assert_eq!(rig.app().session.history(), history);

        rig.send("ui.move", json!({"id": "transport.play"}));
        rig.run("tools.chordProgression", json!({}));
        assert!(replayed::<FormInputs<'_, HarmonyFields<'_>, Harmony>>(&rig));
        rig.run("tools.chordProgression", json!({"progression": "1 4 5"}));
        assert_eq!(rig.value("chords.progression").as_deref(), Some("1 4 5"));
        let before = rig.app().session.history();
        rig.click("chords.preset");
        rig.click("chords.preset.1");
        assert_eq!(rig.value("chords.progression").as_deref(), Some(PROGRESSIONS[1].1));
        assert_eq!(rig.app().session.history(), before, "a chord preset waits for Write");
    }

    #[test]
    fn the_riff_machine_previews_each_change_and_cancel_or_accept_ends_the_sitting() {
        let mut rig = rig();
        rig.run("tools.riffMachine", json!({}));
        rig.frames(3);
        assert!(notes(&rig) == 0 && !rig.app().session.can_undo(), "opening writes nothing");

        // Each control clicked writes the riff anew, all of it one step to undo.
        rig.click("riff.bars.2");
        assert_eq!((notes(&rig), rig.app().session.view.composer.riff.as_ref().map(|p| p.bars)), (32, Some(2)));
        rig.click("riff.arp.off");
        rig.click("riff.flipPitch");
        let shown = rig.app().session.view.composer.riff.clone().unwrap();
        assert_eq!((shown.arp.as_str(), shown.flip_pitch, notes(&rig)), ("off", true, 6));
        assert_eq!(rig.app().session.history().0, ["Riff machine"]);
        // The dice change what they are for, and say so in the settings.
        rig.click("riff.dice.progression");
        rig.click("riff.dice.arp");
        rig.click("riff.dice.levels");
        let thrown = rig.app().session.view.composer.riff.clone().unwrap();
        assert_eq!((thrown.harmony.progression.as_str(), thrown.arp.as_str(), thrown.humanize), (composer::thrown(thrown.seed), "random", 0.25));
        assert!(thrown.seed != shown.seed && thrown.arp_seed != shown.arp_seed && thrown.level_seed != shown.level_seed);

        rig.click("riff.cancel");
        assert!(notes(&rig) == 0 && !rig.app().session.can_undo() && rig.app().session.view.composer.riff.is_none(), "Cancel leaves no trace");

        // Accept alone writes what the window shows.
        rig.run("tools.riffMachine", json!({}));
        rig.frames(3);
        rig.click("riff.go");
        assert_eq!((notes(&rig), rig.app().session.history().0.len(), rig.app().session.view.composer.riff.is_none()), (64, 1, true));
    }

    #[test]
    fn the_chord_tool_writes_only_when_asked_and_stays_open_on_what_it_cannot_write() {
        let mut rig = rig();
        rig.run("tools.chordProgression", json!({}));
        rig.frames(3);
        rig.click("chords.voicing.seventh");
        rig.click("chords.chordBars.2");
        assert!(notes(&rig) == 0, "nothing is written until Write");
        // A progression the engine refuses, typed into the field as a user types it.
        rig.click("chords.progression");
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        rig.text("1 9");
        rig.click("chords.go");
        let app = rig.app();
        assert!(notes(&rig) == 0 && app.session.view.composer.chords.is_some() && app.status.contains("progression"), "{}", app.status);
        rig.click("chords.progression");
        rig.send("ui.key", json!({"key": "A", "ctrl": true}));
        rig.text("2 5 1");
        rig.click("chords.go");
        assert_eq!((notes(&rig), rig.app().session.view.composer.chords.is_none(), rig.app().session.history().0), (12, true, vec!["Chord progression tool"]));
        // The Patterns menu's requests reach the playlist's selection.
        rig.run("playlist.addClip", json!({"start": 0}));
        rig.run("playlist.addClip", json!({"start": 768}));
        rig.run("pattern.selectInPlaylist", json!({}));
        rig.frames(2);
        assert_eq!(rig.app().playlist.selected, [0, 1]);
    }
}
