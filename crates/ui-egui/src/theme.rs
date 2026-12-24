//! The app's look as framework data: the two library themes (`themes/*.json`) the preferences pick
//! between, the root env the preferences ask for, and the UI font stack. One style (flat faces with
//! tight corners, one accent for what is lit, on, chosen or playing) in three palettes that differ
//! only in colour: Charcoal, the default, cool slate greys with a violet accent (the app icon's
//! colour); Dark, the same deeper towards blue-black; Light, cool light greys with dark lettering
//! and a deeper violet. Nothing is sampled from any other application's screens (AGENTS.md §2).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use craft::audio::ui::meter::MeterLook;
use craft::theme::{AppSizes, ColorToken, ContrastChoice, Mode, ModeChoice, MotionChoice, Pins, Rgba, ThemeDef, ThemeId};
use craft::timeline::ui::{TimelineLook, TransportLook};
use craft::ui::buttons::{ActiveLook, PushButtonLook, TextToggleLook};
use craft::ui::contract::{CaptionInk, MemoKey, MemoProps, ThemeScope};
use craft::ui::controls::disclosure::{DropdownArrow, SubmenuArrow};
use craft::ui::dialog::{DialogHeaderLook, DialogTitleAlign};
use craft::ui::fonts::{EmbeddedFace, Emoji, FontRef, LanguageScripts, SEMIBOLD, UiFonts, emoji_icon_font, noto_emoji, set_weight};
use craft::ui::list::{ChosenOption, CommandHighlight};
use craft::ui::menu::{MenuGutters, MenuIcons, MenuMnemonics, MenuShortcutType};
use craft::ui::pickers::PickListWidth;
use craft::ui::runtime::drag::DragBadgeLook;
use craft::ui::runtime::env::{Env, EnvValue, RootEnv, Scale};
use craft::ui::style::ModalBackdrop;
use craft::ui::text::NumberEnter;
use craft::ui::value_drag::{DialDragAxes, DialDragModifiers, DialDragThreshold, DialLook, DialTravel, SliderCapLook};
use loopcraft_engine::Theme;
use loopcraft_engine::prefs::Prefs;

/// The piano roll's note colour groups after the first, which wears its channel's colour: one set
/// for every theme, apart in hue and light enough for dark lettering on them.
pub(crate) const NOTE_GROUPS: [Rgba; 15] = [
    Rgba::rgb(240, 110, 110),
    Rgba::rgb(244, 150, 92),
    Rgba::rgb(238, 196, 86),
    Rgba::rgb(206, 222, 96),
    Rgba::rgb(140, 214, 110),
    Rgba::rgb(96, 208, 150),
    Rgba::rgb(88, 206, 200),
    Rgba::rgb(96, 180, 236),
    Rgba::rgb(118, 142, 240),
    Rgba::rgb(152, 124, 246),
    Rgba::rgb(196, 120, 236),
    Rgba::rgb(236, 118, 204),
    Rgba::rgb(240, 128, 160),
    Rgba::rgb(176, 186, 200),
    Rgba::rgb(214, 170, 130),
];

/// Roboto Condensed (SIL OFL 1.1, see ATTRIBUTION.md), a variable font: one file gives both faces.
const UI_FONT: &[u8] = include_bytes!("../../../assets/fonts/RobotoCondensed-Variable.ttf");

/// The shared craft-fonts faces for other scripts; empty unless built with `CRAFT_FONTS_DIR` (build.rs).
static CRAFT_FONTS: &[EmbeddedFace] = include!(concat!(env!("OUT_DIR"), "/craft_fonts.rs"));

/// Charcoal: dark only, with its high-contrast values.
const CHARCOAL_FILE: &[u8] = include_bytes!("../themes/loopcraft-charcoal.json");
/// Dark and Light: one theme in its two modes.
const DESK_FILE: &[u8] = include_bytes!("../themes/loopcraft-desk.json");
/// The app's own base sizes over the size set's (a menu as narrow as its rows).
const SIZES_FILE: &[u8] = include_bytes!("../themes/loopcraft-sizes.json");

/// The parsed [`SIZES_FILE`], once.
fn sizes() -> Arc<AppSizes> {
    static SIZES: OnceLock<Arc<AppSizes>> = OnceLock::new();
    Arc::clone(SIZES.get_or_init(|| Arc::new(AppSizes::parse_or_default(SIZES_FILE))))
}

/// The font stack with the app face and the craft faces, for `embed::install`. Dense panels need
/// narrow letters, so Roboto Condensed leads the interface family, small readouts
/// (`TypeRole::Mono`) included; the same variable face at its medium weight letters headers and displays.
// `Emoji` is `#[non_exhaustive]`: outside its crate it is built by assigning fields.
#[allow(clippy::field_reassign_with_default)]
pub fn fonts<'a>(scripts: &'a dyn LanguageScripts) -> UiFonts<'a> {
    // The star that marks a favourite, which the app's face lacks: egui's monochrome emoji faces.
    let mut emoji = Emoji::default();
    emoji.monochrome = noto_emoji();
    let mut medium = egui::FontData::from_static(UI_FONT);
    set_weight(&mut medium, 500);
    let mut fonts = UiFonts::new(scripts)
        .app_face("Roboto Condensed", egui::FontData::from_static(UI_FONT), &[FontRef::proportional(), FontRef::monospace()])
        .app_face("Roboto Condensed Medium", medium, &[FontRef::named(SEMIBOLD)]);
    if let Some(icons) = emoji_icon_font() {
        fonts = fonts.app_face("emoji-icon-font", icons, &[FontRef::proportional()]);
    }
    fonts.emoji(emoji).craft_faces(CRAFT_FONTS)
}

/// The theme the root env was made for, which the scopes below take their colours from.
#[derive(Clone, Copy, PartialEq)]
struct Shown(Theme);

impl MemoProps for Shown {
    fn key(&self, key: &mut MemoKey) {
        (self.0 as u8).key(key);
    }
}

impl EnvValue for Shown {
    fn root() -> Self {
        Shown(Theme::default())
    }
}

fn shown(ui: &egui::Ui) -> Shown {
    Env::of(ui).get()
}

/// The motion the preferences ask for: reduced, full, or (left unset) the system's.
pub fn motion(prefs: &Prefs) -> MotionChoice {
    match prefs.reduce_motion {
        Some(true) => MotionChoice::Reduced,
        Some(false) => MotionChoice::Full,
        None => MotionChoice::System,
    }
}

/// The root env the preferences ask for: the library theme and its mode, contrast, motion, scale,
/// no tooltips, and the app-wide looks (the drag badge's landing edge, the desk meter, the
/// sequencer transport). Contrast, motion and scale the user left unset follow the system's.
pub fn root_env(prefs: &Prefs, base: RootEnv) -> RootEnv {
    let (theme, dark) = library(prefs.theme);
    let mut env = base
        .mode(if dark { ModeChoice::Dark } else { ModeChoice::Light })
        .contrast(match prefs.high_contrast {
            Some(true) => ContrastChoice::High,
            Some(false) => ContrastChoice::Standard,
            None => ContrastChoice::System,
        })
        .tooltips(false);
    env.motion = motion(prefs);
    env.sizes = sizes();
    env = match prefs.ui_scale {
        Some(scale) => env.scale(Scale::new(scale as f32)),
        // The OS text scale, 1 where it gives none.
        None => env.system_scale(),
    };
    if let Some(theme) = theme {
        env = env.library_theme(Arc::clone(theme));
    }
    env.values.set(Shown(prefs.theme));
    // Enter in a number field first ends the typing; the next one answers the dialog around it.
    env.values.set(NumberEnter::EndsEdit);
    // Escape in a field gives the keyboard back to the window (the typing keyboard, the shortcuts), as it always did.
    env.escape_leaves_fields = true;
    // The arrangement, piano roll and sample editor share the music timeline surfaces.
    env.values.set(TimelineLook::Music);
    env.values.set(DragBadgeLook::Status).set(MeterLook::Desk).set(TransportLook::Sequencer);
    env.values.set(DialLook::Knob).set(DialTravel::Fixed(140)).set(SliderCapLook::Ridged);
    // A knob follows only the vertical part of a drag. Shift gives fine pointer control.
    env.values.set(DialDragAxes::VerticalClamped).set(DialDragModifiers::ShiftFine).set(DialDragThreshold::Desktop);
    // A window's title stands centred in a slim bar across its top, and a form's labels read as its values do.
    env.values.set(DialogHeaderLook::Flat).set(DialogTitleAlign::Centre).set(CaptionInk::Normal);
    // One accent for what is on: an on key, tool or picked segment is a solid accent tile.
    env.values.set(ActiveLook::Solid);
    // A filled face separates idle actions without boxing every label in a bright outline.
    if prefs.high_contrast != Some(true) {
        env.values.set(PushButtonLook::Filled).set(TextToggleLook::new(ActiveLook::Solid).filled());
    }
    // Prompts and dialogs stand on their own shadow; the window behind them is not dimmed.
    env.values.set(ModalBackdrop::Clear);
    // Quiet text menus: the hover tint (no accent fill), no row icons, slanted dim shortcuts, no
    // underlined letters, a stroked `›` for a submenu; pick lists mark their choice with a radio
    // and are as wide as their rows.
    env.values
        .set(CommandHighlight::Hover)
        .set(MenuIcons::Hidden)
        .set(MenuShortcutType::Slanted)
        .set(MenuMnemonics::Hidden)
        .set(SubmenuArrow::Chevron)
        .set(DropdownArrow::Triangle)
        .set(MenuGutters::Both)
        .set(ChosenOption::Radio)
        .set(PickListWidth::Content);
    env
}

/// `a` moved towards `b` by `t`, both opaque.
pub(crate) fn mix(a: Rgba, b: Rgba, t: f32) -> Rgba {
    let part = |a: u8, b: u8| egui::lerp(f32::from(a)..=f32::from(b), t).round() as u8;
    let (Rgba([ar, ag, ab, _]), Rgba([br, bg, bb, _])) = (a, b);
    Rgba::rgb(part(ar, br), part(ag, bg), part(ab, bb))
}

/// The plugins' rows in the browser's tree, on dark surfaces and on light ones.
const PLUGINS: Rgba = Rgba::rgb(240, 156, 196);
const PLUGINS_ON_LIGHT: Rgba = Rgba::rgb(170, 50, 110);

/// A part of the window whose surfaces stand a step from the theme's own: the depth of the desk.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Part {
    /// The desk's upper row: the bar a step lighter.
    UpperRow,
    /// A shallow well: the project, the hint, a dropdown.
    Shallow,
    /// A raised tile with a key's hairline: the menus.
    Tile,
    /// What lies flush in a well that has its own edge: the lanes of a meter, a graph.
    Flush,
    /// A value to read at a glance, in the accent itself.
    Readout,
    /// Controls that step back: their glyphs and labels in the ink of a caption.
    Quiet,
    /// The song position's thin rail, its played part in a softened accent.
    Rail,
    /// The panels' title bars, a step lighter than the panels under them.
    TitleBar,
    /// Tools at hand: their glyphs in the full ink at rest.
    Bright,
    /// The browser's tree, recessed, each section's rows in its own tint.
    Tree,
    /// The mixer: a track's sends in the accent.
    Mixer,
    /// A list whose picked row is framed and not filled.
    Framed,
    /// A picker's lists: the chosen row in the accent.
    Picker,
    /// A parameter's cell: its name in the full ink over a quieter value.
    Cell,
}

impl Part {
    /// Moves this part's colours, from the theme's own. High contrast pins its colours over them.
    fn shade(self, pins: &mut Pins, light: bool) {
        use ColorToken as T;
        let color = |token| pins.colors.get(&token).copied();
        let (chrome, sunken, panel) = (color(T::SurfaceChrome), color(T::SurfaceSunken), color(T::SurfacePanel));
        let (raised, edge, accent) = (color(T::SurfaceRaised), color(T::LineButtonEdge), color(T::AccentIndicator));
        let moved: Vec<_> = match self {
            Part::TitleBar => [T::SurfaceBackground, T::SurfacePanel, T::SurfaceChrome].map(|bar| raised.map(|face| (bar, face))).into(),
            Part::UpperRow => vec![chrome.map(|bar| (T::SurfaceChrome, mix(bar, Rgba::WHITE, 0.03)))],
            Part::Shallow => {
                let well = sunken.zip(panel).map(|(deep, face)| mix(deep, face, 0.5));
                vec![well.map(|well| (T::SurfaceSunken, well)), well.map(|well| (T::LineControlEdge, mix(well, Rgba::BLACK, 0.22)))]
            }
            Part::Tile => vec![raised.zip(edge).map(|(face, edge)| (T::LineBorder, mix(face, edge, 0.75)))],
            Part::Flush => {
                let line = color(T::LineDivider).map(|line| (T::LineMark, line));
                [T::LineControlEdge, T::LineBorder].map(|edge| sunken.map(|well| (edge, well))).into_iter().chain([line]).collect()
            }
            Part::Readout => vec![accent.map(|ink| (T::AccentText, ink))],
            Part::Bright => vec![color(T::TextNormal).map(|ink| (T::TextMuted, ink))],
            Part::Tree => {
                let ink = if light { PLUGINS_ON_LIGHT } else { PLUGINS };
                let under = if light { panel } else { sunken };
                vec![under.map(|under| (T::SurfaceBackground, under)), Some((T::StatusBadText, ink))]
            }
            Part::Picker => vec![color(T::SurfaceCanvas).zip(accent).map(|(under, accent)| (T::StateSelected, mix(under, accent, 0.25)))],
            Part::Cell => vec![color(T::TextNormal).map(|ink| (T::TextMuted, ink)), color(T::TextMuted).map(|ink| (T::TextNormal, ink))],
            Part::Mixer => vec![accent.map(|ink| (T::StatusGoodSolid, ink))],
            Part::Framed => vec![color(T::SurfaceCanvas).map(|under| (T::StateSelected, under))],
            Part::Quiet => vec![color(T::TextMuted).map(|ink| (T::TextNormal, ink))],
            Part::Rail => {
                let played = chrome.zip(accent).map(|(bar, accent)| mix(bar, accent, 0.6));
                vec![color(T::LineDivider).map(|line| (T::LineButtonEdge, line)), played.map(|ink| (T::AccentIndicator, ink))]
            }
        };
        pins.colors.extend(moved.into_iter().flatten());
    }

    /// The scope a container of this part takes (`Row::theme`).
    pub(crate) fn scope(self, ui: &egui::Ui) -> ThemeScope {
        static PARTS: Mutex<BTreeMap<(Part, u8), Arc<ThemeDef>>> = Mutex::new(BTreeMap::new());
        let Shown(theme) = shown(ui);
        let Some(def) = library(theme).0 else { return ThemeScope::new() };
        let mut parts = PARTS.lock().unwrap_or_else(PoisonError::into_inner);
        let part = parts.entry((self, theme as u8)).or_insert_with(|| {
            let mut def = ThemeDef::clone(def);
            for mode in [Mode::Light, Mode::Dark] {
                self.shade(def.pins.get_mut(mode), mode == Mode::Light);
            }
            Arc::new(def)
        });
        ThemeScope::new().theme(Arc::clone(part))
    }
}

/// `scope` with its body text and labels a step smaller than the desk's (`typography.message_body`): the forms and
/// lists of the tool windows and pickers, and the desk's snap and scale selectors.
pub(crate) fn fine(scope: ThemeScope) -> ThemeScope {
    scope.message_box(true)
}

/// The scope of the theme's own colours, for what stands inside a [`Part`].
pub(crate) fn own(ui: &egui::Ui) -> ThemeScope {
    library(shown(ui).0).0.map_or_else(ThemeScope::new, |def| ThemeScope::new().theme(Arc::clone(def)))
}

/// The parsed def and dark flag of a theme, for the theme chips.
// PLAN: `Option` because a theme file that fails to parse has no def; settings-performance-w5 shows the framework's default look for `None`.
pub(crate) fn def(theme: Theme) -> Option<(&'static ThemeDef, bool)> {
    let (def, dark) = library(theme);
    def.map(|def| (def.as_ref(), dark))
}

/// The one map from the preference to a library theme and whether it shows in dark mode. A theme
/// whose file fails to parse has none: the root env then keeps the framework's own default theme.
fn library(theme: Theme) -> (Option<&'static Arc<ThemeDef>>, bool) {
    static CHARCOAL: OnceLock<Option<Arc<ThemeDef>>> = OnceLock::new();
    static DESK: OnceLock<Option<Arc<ThemeDef>>> = OnceLock::new();
    match theme {
        Theme::Charcoal => (CHARCOAL.get_or_init(|| parsed(CHARCOAL_FILE)).as_ref(), true),
        Theme::Dark => (DESK.get_or_init(|| parsed(DESK_FILE)).as_ref(), true),
        Theme::Light => (DESK.get_or_init(|| parsed(DESK_FILE)).as_ref(), false),
    }
}

/// The theme in `bytes`; a file that fails to parse (which the tests below rule out) gives the
/// suite's default theme, so the app still opens in a complete look.
fn parsed(bytes: &[u8]) -> Option<Arc<ThemeDef>> {
    let own = craft::theme::format::parse(bytes).map(|file| file.theme).ok();
    let theme = own.or_else(|| craft::theme::builtins().iter().find(|t| t.id == ThemeId::suite_default()).cloned());
    theme.map(Arc::new)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::ui::fonts::{I18nScripts, SystemFonts};

    /// A host can give its session a theme the saved preferences do not have: the scoped parts follow the session too.
    #[test]
    fn scoped_parts_follow_the_theme_of_the_session() {
        let mut session = loopcraft_engine::Session::default();
        session.view.theme = Theme::Light;
        let rig = crate::rig::Rig::with(session, 1.0 / 60.0);
        assert_eq!(loopcraft_engine::prefs::theme(), Theme::Charcoal);
        // The hint's well, a part in colours of its own, past the end of its text.
        let at = rig.rect("hint").right_center() - egui::vec2(2.0, 0.0);
        let well = rig.fill_at(at).unwrap();
        assert!(well.r() > 128 && well.g() > 128 && well.b() > 128, "{well:?} in the light theme");
    }

    #[test]
    fn every_symbol_the_interface_letters_with_has_a_glyph() {
        let ctx = egui::Context::default();
        // The app's own faces only: what the installed fonts of the machine running the test have says nothing.
        fonts(&I18nScripts).system_fonts(SystemFonts::Off).install(&ctx);
        // Fonts set in a pass are there from the next one.
        for _ in 0..2 {
            ctx.run_ui(egui::RawInput::default(), |_| {}).textures_delta.clear();
        }
        // Every character outside ASCII in the interface's lettering.
        let symbols = "\u{b0}\u{b1}\u{b7}\u{d7}\u{e9}\u{2013}\u{2014}\u{2022}\u{2026}\u{2212}\u{2605}";
        let face = egui::FontId::new(12.0, FontRef::proportional().family());
        let missing: String = symbols.chars().filter(|c| !ctx.fonts_mut(|fonts| fonts.has_glyph(&face, *c))).collect();
        assert!(missing.is_empty(), "no glyph for {:?} in {face:?}", missing.escape_unicode().to_string());
    }

    /// The favourite star and a Japanese name lay out with the faces the build embedded, with
    /// craft-fonts (`CRAFT_FONTS_DIR`, how releases and the look captures build) or without:
    /// a missing glyph would panic here, as it does under egui_kittest.
    #[test]
    fn the_star_and_names_in_other_scripts_lay_out_with_the_embedded_faces() {
        let ctx = egui::Context::default();
        ctx.set_missing_glyph_policy(egui::MissingGlyphPolicy::Panic);
        fonts(&I18nScripts).system_fonts(SystemFonts::Off).install(&ctx);
        let text = if CRAFT_FONTS.is_empty() { "\u{2605} Lead" } else { "\u{2605} \u{97f3}\u{697d}" };
        for _ in 0..3 {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                ui.label(text);
                ui.label(egui::RichText::new(text).font(egui::FontId::new(12.0, FontRef::proportional().family())));
            })
            .textures_delta
            .clear();
        }
    }

    /// The app draws its favourite star in the plugin manager under egui_kittest, which panics on
    /// a glyph no face has, with the faces the build embedded.
    #[test]
    fn the_plugin_managers_favourite_star_draws_in_the_running_app() {
        let mut rig = crate::rig::Rig::with(loopcraft_engine::Session::default(), 0.25);
        rig.run("options.plugins", serde_json::json!({"open": true}));
        rig.click("plugins.sampler.favorite");
        rig.frames(3);
        assert!(rig.has("plugins.sampler.favorite"), "the plugin manager stays open with its star");
    }

    /// The app's sizes file names only base values the size set has, in range: a bad one would
    /// be dropped silently at run time.
    #[test]
    fn the_app_sizes_file_parses() {
        let sizes = AppSizes::parse(SIZES_FILE).unwrap_or_else(|errors| panic!("loopcraft-sizes.json does not parse:\n{errors}"));
        assert!(!sizes.is_empty(), "the sizes file sets its overrides");
    }

    #[test]
    fn lettering_and_marks_stand_out_from_what_they_are_on_in_every_theme() {
        for (name, bytes) in [("loopcraft-charcoal.json", CHARCOAL_FILE), ("loopcraft-desk.json", DESK_FILE)] {
            let file = match craft::theme::format::parse(bytes) {
                Ok(file) => file,
                Err(errors) => panic!("{name} does not parse:\n{errors}"),
            };
            // Every mode the theme has, in standard and high contrast, compact and comfortable.
            let report = craft::theme::report::contrast_report(&file.theme);
            assert!(!report.appearances.is_empty(), "{name}: the sweep resolved no appearance");
            for appearance in &report {
                assert!(appearance.warnings.is_empty(), "{name}, {}: {:?}", appearance.label(), appearance.warnings);
            }
        }
    }
}
