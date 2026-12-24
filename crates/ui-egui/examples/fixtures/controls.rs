//! Control checks for the look driver, using the window's finished access tree and the real transport.

use craft::ui::contract::Role;
use craft::ui::runtime::egui::access::{AccessTree, is_interactive};
use craft::ui::runtime::windows::WindowHost;
use egui_kittest::Harness;
use loopcraft_ui_egui::LoopcraftApp;
use serde_json::{Value, json};

use super::{settle, step_by};

pub fn handle(harness: &mut Harness<'_, LoopcraftApp>, method: &str, params: &Value) -> Option<Result<Value, String>> {
    Some(match method {
        "harness.rackLampDecay" => rack_lamp_decay(harness),
        "harness.readClippedPeak" => clipped_peak(harness, params),
        _ => return None,
    })
}

fn tree(harness: &Harness<'_, LoopcraftApp>) -> Result<AccessTree, String> {
    WindowHost::of(&harness.ctx).access_tree_view(egui::ViewportId::ROOT).ok_or_else(|| "missing window access tree".into())
}

fn clipped_peak(harness: &Harness<'_, LoopcraftApp>, params: &Value) -> Result<Value, String> {
    let expected = params["value"].as_str().ok_or("expected a peak reading")?;
    let tree = tree(harness)?;
    let nodes = tree.find_key("mixer.0.peak");
    let [node] = nodes.as_slice() else { return Err("expected one master peak button".into()) };
    if tree.role_of(*node) != Some(Role::BUTTON) || !is_interactive(&tree, *node) {
        return Err("the master peak cannot be reset by button".into());
    }
    let value = tree.value_of(*node).ok_or("missing master peak value")?;
    if value != expected || !tree.name_of(*node).is_some_and(|label| label.starts_with(value)) {
        return Err(format!("expected peak {expected:?}, got {value:?} with accessible name {:?}", tree.name_of(*node)));
    }
    Ok(json!(value))
}

/// kittest sets animation_time to zero, which switches off Craft's motion service. Let this fixture
/// use the normal motion policy and the same theme duration as the live rack.
fn rack_lamp_decay(harness: &mut Harness<'_, LoopcraftApp>) -> Result<Value, String> {
    let previous = harness.ctx.global_style().animation_time;
    harness.ctx.global_style_mut(|style| style.animation_time = egui::Style::default().animation_time);
    let result = measure_lamp_decay(harness);
    harness.ctx.global_style_mut(|style| style.animation_time = previous);
    result
}

/// The passive lamp reports whether the note is playing. Its easing happens in paint, so read the
/// centre of the actual face at both ends and during the fade, keeping the last frame for the driver.
fn measure_lamp_decay(harness: &mut Harness<'_, LoopcraftApp>) -> Result<Value, String> {
    settle(harness);
    let off = tree(harness)?;
    let dark = harness.render()?;
    harness.state_mut().session.execute("transport.play", &json!({})).map_err(|e| e.to_string())?;
    settle(harness);
    let on = tree(harness)?;
    let lit = harness.render()?;
    harness.state_mut().session.execute("transport.stop", &json!({})).map_err(|e| e.to_string())?;

    let lamp = on
        .with_role(Role::STATUS)
        .into_iter()
        .find(|&node| {
            on.key_of(node).is_some_and(|key| key.starts_with("rack.") && key.ends_with(".playing"))
                && !is_interactive(&on, node)
                && on.numeric_of(node).and_then(|reading| reading.value).is_some_and(|value| value > 0.0)
                && off.numeric_of(node).and_then(|reading| reading.value) == Some(0.0)
        })
        .ok_or("no passive rack lamp lit during playback")?;
    let centre = on.bounds_of(lamp).ok_or("missing rack lamp bounds")?.center() * harness.ctx.pixels_per_point();
    let (x, y) = (centre.x as u32, centre.y as u32);
    let dark = dark.get_pixel_checked(x, y).ok_or("unlit lamp outside the window")?;
    let lit = lit.get_pixel_checked(x, y).ok_or("lit lamp outside the window")?;
    // Use whichever colour channel changes most in the chosen theme.
    let (channel, (unlit, lit)) = dark.0.into_iter().zip(lit.0).enumerate().max_by_key(|(_, (a, b))| a.abs_diff(*b)).ok_or("missing lamp colour")?;
    let (low, high) = (f32::from(unlit), f32::from(lit));
    if low == high {
        return Err("playing a note did not change the rack lamp".into());
    }

    // The normal harness step can span the whole fade. Advance one display frame at a time here.
    for _ in 0..8 {
        step_by(harness, 1.0 / 60.0);
        let released = tree(harness)?;
        if released.numeric_of(lamp).and_then(|reading| reading.value) != Some(0.0) {
            continue;
        }
        let frame = harness.render()?;
        let pixel = frame.get_pixel_checked(x, y).ok_or("released lamp outside the window")?;
        let value = pixel.0.get(channel).copied().ok_or("missing lamp channel")?;
        let level = (f32::from(value) - low) / (high - low);
        if level > 0.0 && level < 1.0 {
            return Ok(json!(level));
        }
    }
    Err("no intermediate brightness as the rack lamp went out".into())
}
