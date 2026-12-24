//! The app's own look for the framework's buttons, over the theme's colours: a key at rest is a
//! tile with a fine hairline inside its edge, a step lighter under the pointer and a shade darker
//! while it is held, so it reads as a key standing on the bar. High contrast keeps the
//! framework's outlined faces, which ask for no filled variant.

use std::sync::Arc;

use craft::audio::ui::step_lane::StepLane;
use craft::behavior::Value;
use craft::theme::variant::{Emphasis, Tone};
use craft::theme::{Contrast, CustomVariant, Mode, RadiusStep, Rgba, Size, States, Tokens, Variant, VariantLook};
use craft::ui::buttons::{Button, ButtonFrame, FILLED, IconButton, ToggleButton};
use craft::ui::choice::{Segmented, Switch};
use craft::ui::contract::{Component as _, Looks};
use craft::ui::sections::{HeaderStrength, TitleRow};
use craft::ui::style::{StyleCx, UiTokens};
use craft::ui::tile_grid::Tile;

use crate::theme::mix;

/// The raised tile every filled neutral button takes ([`install`]).
pub(crate) const RAISED: Variant = Variant::Custom(CustomVariant::new::<()>("loopcraft.raised", raised));

fn raised(tokens: &Tokens) -> VariantLook {
    let (face, edge) = (tokens.color.surface.control, tokens.color.line.button_edge);
    let filled = VariantLook::of(Emphasis::Filled, Tone::Neutral, tokens);
    let near = mix(face, edge, 0.7);
    VariantLook::new(States::new(face, near, mix(face, Rgba::BLACK, 0.06), face), filled.text)
        .muted(filled.muted)
        .edge(States::new(edge, edge, edge, mix(face, edge, 0.5)))
        .radius(RadiusStep::Button)
}

/// `cx` with the filled variant drawn as the raised tile.
fn keyed<'a>(cx: &StyleCx<'a>) -> StyleCx<'a> {
    if cx.variant == FILLED { cx.with_variant(RAISED) } else { *cx }
}

/// The style `style` gives with `edit`'s changes to the tokens it reads.
fn retoned<S>(cx: &StyleCx<'_>, edit: impl FnOnce(&mut Tokens), style: impl FnOnce(&StyleCx<'_>) -> S) -> S {
    let mut tokens = Tokens::clone(cx.tokens);
    edit(&mut tokens);
    // The density is spent: the tokens hold the sizes it gave.
    let tokens = UiTokens::new(Arc::new(tokens), cx.mode(), cx.contrast(), Size::Compact);
    let mut cx = *cx;
    cx.tokens = &tokens;
    style(&cx)
}

/// The steps of the rack: keys that stand on the panel, a step lighter than the other keys, every other beat tinted.
fn steps(tokens: &mut Tokens, light: bool) {
    let colors = &mut tokens.color;
    let edge = colors.line.button_edge;
    colors.surface.control = mix(colors.surface.control, edge, 0.45);
    colors.line.control_edge = edge;
    colors.accent.soft = mix(colors.accent.soft, colors.accent.indicator, if light { 0.18 } else { 0.08 });
    // Lit, a step is a plain accent tile: its brightness tells it from one that is off.
    colors.text.on_accent_fill = colors.accent.fill;
}

/// The style replacements the framework is installed with.
pub(crate) fn looks() -> Looks {
    let mut looks = Looks::new();
    // A dropdown's closed box is a well, not a key.
    looks.style::<Button<'static>>(|cx, key| if key.frame == ButtonFrame::Dropdown { Button::style(cx, key) } else { Button::style(&keyed(cx), key) });
    looks.style::<IconButton<'static>>(|cx, key| IconButton::style(&keyed(cx), key));
    // A labelled toggle asks for no variant of its own: it is the outlined one.
    looks.style::<ToggleButton<'static>>(|cx, key| {
        let labelled = cx.variant == Variant::SECONDARY && cx.contrast() == Contrast::Standard;
        ToggleButton::style(&if labelled { cx.with_variant(RAISED) } else { *cx }, key)
    });
    // A dialog's title is as large as the text under it.
    looks.style::<TitleRow<'static>>(|cx, mut key| {
        if key.strength == HeaderStrength::Heading {
            key.strength = HeaderStrength::Section;
        }
        TitleRow::style(cx, key)
    });
    // A plugin in the picker is a key with its lamp.
    looks.style::<Tile<'static>>(|cx, key| {
        retoned(
            cx,
            |tokens| {
                tokens.color.surface.sunken = tokens.color.surface.control;
                tokens.size.icon.lg = tokens.size.control.md;
                tokens.size.handle.md = tokens.size.icon.glyph_sm;
            },
            |cx| Tile::style(cx, key),
        )
    });
    // A lamp as large as its row's knobs.
    looks.style::<Switch<'static>>(|cx, key| retoned(cx, |tokens| tokens.size.icon.sm *= 1.1, |cx| Switch::style(cx, key)));
    looks.style::<StepLane<'static>>(|cx, key| {
        if key.graph_wells || cx.contrast() == Contrast::High {
            return StepLane::style(cx, key);
        }
        let light = cx.mode() == Mode::Light;
        retoned(cx, |tokens| steps(tokens, light), |cx| StepLane::style(cx, key))
    });
    // Neighbouring choices stand close, so a row of twelve fits beside its caption.
    snug::<u8>(&mut looks);
    snug::<u32>(&mut looks);
    snug::<f32>(&mut looks);
    snug::<&'static str>(&mut looks);
    looks
}

/// The choices of a [`Segmented`] row over a `T`, close together.
fn snug<T: Value>(looks: &mut Looks) {
    looks.style::<Segmented<'static, T>>(|cx, key| {
        retoned(cx, |tokens| tokens.space.gap.item = tokens.space.gap.tight, |cx| Segmented::<'static, T>::style(cx, key))
    });
}
