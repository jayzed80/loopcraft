//! MIDI velocity editor. One square takes the press so that even overlapping point
//! targets select the nearest velocity. The controls beside it are its keyboard path.

use craft::behavior::{PartKey, PointerButton, PressPhase, Sense};
use craft::ui::choice::GroupStyle;
use craft::ui::contract::{Access, Common, Component, Cx, MeasureCx, Name, NoValue, Outcome, PaintUi, Pointer as _, Props as _, Role, Show as _};
use craft::ui::primitives::{PaintShape, StrokeWidth};
use craft::ui::style::{Corners, RuleKind, StyleCx, SurfaceKind};
use egui::{Pos2, Rect, Response, Ui, Vec2, pos2, vec2};
use loopcraft_engine::prefs;

use super::{CURVE_H, GRAB, last_key};

/// The chart inside the point targets' margin.
pub(super) fn plot(bounds: Rect) -> Rect {
    bounds.shrink(GRAB)
}

/// Where a pair of struck and played velocities lands.
pub(super) fn at(plot: Rect, [x, y]: [u8; 2]) -> Pos2 {
    pos2(plot.left() + plot.width() * f32::from(x) / 127.0, plot.bottom() - plot.height() * f32::from(y) / 127.0)
}

#[derive(craft::ui::contract::Component)]
#[component(unregistered)]
struct VelocityPlot {
    #[common]
    common: Common,
    shape: prefs::Velocity,
    selected: usize,
    struck: Option<u8>,
}

struct PlotOutput {
    response: Response,
    remove: Option<Pos2>,
}

impl Outcome for PlotOutput {
    type Value = NoValue;

    fn response(&self) -> &Response {
        &self.response
    }
}

impl Component for VelocityPlot {
    const ROLE: Role = Role::GRAPHICS_OBJECT;
    const STOPS: bool = false;
    const PARTS: bool = false;
    const OVERLAYS: bool = false;
    type Style = GroupStyle;
    type Output = PlotOutput;

    fn style(_: &StyleCx<'_>, _: VelocityPlotStyleKey) -> GroupStyle {
        GroupStyle::default()
    }

    fn measure(&mut self, cx: &MeasureCx<'_, Self>) -> Vec2 {
        cx.picture_size(CURVE_H, CURVE_H, |width| width)
    }

    fn sense(&self) -> Sense {
        Sense::PRESS | Sense::CONTEXT_CLICK
    }

    fn access(&self, access: &mut Access, cx: &Cx<'_, Self>) {
        let area = plot(cx.rect);
        let mut through = Vec::new();
        for (n, &[x, y]) in self.shape.points.iter().enumerate() {
            let node = access.node(PartKey::new("point").at(n as u64), Role::GRAPHICS_OBJECT);
            node.automation_key(&n.to_string()).bounds(Rect::from_center_size(at(area, [x, y]), vec2(2.0 * GRAB, 2.0 * GRAB)));
            node.name = Name::Text(format!("Point {}: {x} plays {y}", n + 1));
            node.selected = Some(n == self.selected);
            through.push(format!("{x} plays {y}"));
        }
        let through = if through.is_empty() { "as struck".to_string() } else { through.join(", ") };
        access.value(format!("{through}. {}", last_key(self.struck, &self.shape)));
    }

    fn paint(&mut self, ui: &mut PaintUi<'_>, cx: &Cx<'_, Self>) {
        let area = plot(cx.rect);
        let at = |point| at(area, point);
        let draw = ui.draw();
        draw.surface(cx.rect, SurfaceKind::Sunken, Corners::All);
        for quarter in [32, 64, 96] {
            draw.rule(RuleKind::Divider, at([quarter, 0]), at([quarter, 127]));
            draw.rule(RuleKind::Divider, at([0, quarter]), at([127, quarter]));
        }
        draw.rule(RuleKind::Edge, at([0, 0]), at([127, 127]));
        let points = &self.shape.points;
        let first = points.first().is_none_or(|p| p[0] != 0).then_some([0, 0]);
        let last = points.last().is_none_or(|p| p[0] != 127).then_some([127, 127]);
        let line = first.into_iter().chain(points.iter().copied()).chain(last).map(at).collect();
        let accent = draw.role(|color| color.accent.indicator);
        let ink = draw.role(|color| color.text.normal);
        draw.stroke_path(line, StrokeWidth::Medium, accent);
        for (n, &point) in points.iter().enumerate() {
            let center = at(point);
            // The larger outlined point also distinguishes the selection without colour.
            if n == self.selected {
                draw.fill(&PaintShape::Circle(center, GRAB * 0.7), ink);
                draw.fill(&PaintShape::Circle(center, GRAB * 0.45), accent);
            } else {
                draw.fill(&PaintShape::Circle(center, GRAB * 0.4), ink);
            }
        }
        if let Some(v) = self.struck {
            let landed = at([v.min(127), self.shape.apply(v)]);
            draw.rule(RuleKind::Edge, at([v.min(127), 0]), at([v.min(127), 127]));
            draw.fill(&PaintShape::Circle(landed, GRAB * 0.45), draw.role(|color| color.data.series[1]));
        }
    }

    fn finish(self, cx: Cx<'_, Self>) -> Self::Output {
        // Craft routes secondary presses through the component's context gesture. Only a
        // pointer release has a location to remove a point at (a menu key has none).
        let remove = match cx.press().phase {
            PressPhase::Release { start, pos, .. } if start.button == PointerButton::Secondary => Some(pos),
            _ => None,
        };
        PlotOutput { response: cx.response.clone(), remove }
    }
}

pub(super) fn show(ui: &mut Ui, port: &str, shape: prefs::Velocity, selected: Option<u8>, struck: Option<u8>) -> (Response, Option<Pos2>) {
    let selected = shape.points.iter().position(|p| Some(p[0]) == selected).unwrap_or(0);
    let plot = VelocityPlot { common: Common::new(), shape, selected, struck };
    let out = plot
        .label(format!("Velocity curve of {port}"))
        .automation_key("settings.midi.curve")
        .tooltip("Click to add a point, drag one to move it, right-click one to take it away")
        .ltr_axis()
        .show(ui);
    (out.response, out.remove)
}
