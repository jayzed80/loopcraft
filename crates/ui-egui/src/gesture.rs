//! The one map from framework gestures to the engine's undo merge.

use craft::behavior::{EditEvent, EditEvents, GestureId, Mixed};

/// The engine's merge key of gesture `id` on `what`: `"{what}#{id}"`. The engine folds every command that
/// carries the same `drag` key into one undo step.
pub(crate) fn drag_key(what: &str, id: GestureId) -> String {
    format!("{what}#{}", id.0)
}

/// A Draw press places a new object immediately. If that same press
/// becomes a drag, the object follows the pointer until release. Clips moved by their body
/// follow it the same way ([`Self::carry`]).
pub(crate) struct Placement<T> {
    target: T,
    what: &'static str,
    origin: egui::Pos2,
    gesture: GestureId,
    revision: u64,
    moving: bool,
}

impl<T> Placement<T> {
    pub(crate) fn begin(ctx: &egui::Context, revision: u64, gesture: GestureId, target: T) -> Option<Self> {
        let input = craft::ui::runtime::pointer::press_state(ctx);
        let press = input.press.filter(|p| p.button == craft::behavior::PointerButton::Primary)?;
        input.buttons.contains(craft::behavior::Buttons::PRIMARY).then_some(Self {
            target,
            what: "draw",
            origin: press.origin,
            gesture,
            revision,
            moving: false,
        })
    }

    /// Takes over a drag of `what` a component has begun, whose press started at `origin`.
    pub(crate) fn carry(ctx: &egui::Context, revision: u64, gesture: GestureId, what: &'static str, origin: egui::Pos2, target: T) -> Option<Self> {
        let buttons = craft::ui::runtime::pointer::press_state(ctx).buttons;
        buttons.contains(craft::behavior::Buttons::PRIMARY).then_some(Self { target, what, origin, gesture, revision, moving: true })
    }

    /// What it holds and its merge key, while the project is as the gesture left it.
    pub(crate) fn held(&self, revision: u64) -> Option<(&T, String)> {
        (self.revision == revision).then(|| (&self.target, drag_key(self.what, self.gesture)))
    }

    /// The gesture for the project at `revision`: when something else edited it meanwhile, on what `find` makes of the
    /// target in it, or not at all.
    pub(crate) fn renewed(self, revision: u64, find: impl FnOnce(T) -> Option<T>) -> Option<Self> {
        if self.revision == revision {
            return Some(self);
        }
        Some(Self { target: find(self.target)?, revision, ..self })
    }

    /// Drop stale indices on any intervening project edit or new press.
    /// The host returns the revision after applying its own movement.
    pub(crate) fn follow(
        mut self,
        ctx: &egui::Context,
        revision: u64,
        cancel: bool,
        update: impl FnOnce(&T, &str, egui::Pos2, f32, bool) -> u64,
    ) -> Option<Self> {
        let frame = craft::ui::runtime::pointer::frame(ctx);
        let held = frame.buttons.contains(craft::behavior::Buttons::PRIMARY);
        if cancel || self.revision != revision || frame.press.is_some() || !ctx.input(|i| i.focused) {
            return None;
        }
        if (held || frame.release == Some(craft::behavior::PointerButton::Primary))
            && let Some(pos) = frame.pick_pos
        {
            self.moving |= self.origin.distance(pos) > frame.slop;
            if self.moving {
                self.revision = update(&self.target, &drag_key(self.what, self.gesture), pos, pos.x - self.origin.x, held);
            }
        }
        held.then_some(self)
    }
}

/// The values and merge keys of an edit's events: `Begin`, `Update` and `Commit` carry the key, `Set` none, and a
/// `Cancel` carrying its `before` yields it with the same key so the engine pops the step. A `Begin` or `Cancel`
/// whose start was mixed (several values at once) yields nothing: there is no one value to run.
pub(crate) fn steps<T: Clone>(events: &EditEvents<T>, what: &str) -> Vec<(T, Option<String>)> {
    let same = |before: &Mixed<T>| match before {
        Mixed::Same(value) => Some(value.clone()),
        Mixed::Mixed => None,
    };
    events
        .iter()
        .filter_map(|event| match event {
            EditEvent::Begin { id, before, .. } => same(before).map(|value| (value, Some(drag_key(what, *id)))),
            EditEvent::Update { id, value, .. } => Some((value.clone(), Some(drag_key(what, *id)))),
            EditEvent::Commit { id, after, .. } => Some((after.clone(), Some(drag_key(what, *id)))),
            EditEvent::Cancel { id, before: Some(before), .. } => same(before).map(|value| (value, Some(drag_key(what, *id)))),
            EditEvent::Cancel { before: None, .. } => None,
            EditEvent::Set { after, .. } => Some((after.clone(), None)),
            // A step kind the framework adds later carries no value the engine knows how to merge.
            _ => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft::behavior::CancelReason;

    /// Guards the `Cancel` arm: a cancel gives back the value its gesture began from under the gesture's own key, so
    /// the engine (which pops a step that is back where it began) undoes the drag; a mixed start or none gives nothing,
    /// so no command runs with a made-up value.
    #[test]
    fn a_cancelled_gesture_gives_back_its_start_under_the_same_key_only_when_it_began_from_one_value() {
        let id = GestureId::new(7);
        // A `Begin` and its `Cancel` in one pass fold to nothing, so each is a pass of its own.
        let began: EditEvents<f64> = EditEvent::begin(id, Mixed::Same(0.25), "Volume".into(), None).into();
        let begun = steps(&began, "rack.0.volume");
        let key = begun.first().and_then(|(_, key)| key.clone());
        assert!(key.is_some(), "the gesture's begin carries its key: {begun:?}");

        let cancelled: EditEvents<f64> = EditEvent::cancel(id, CancelReason::Escape, Some(Mixed::Same(0.25))).into();
        assert_eq!(steps(&cancelled, "rack.0.volume"), [(0.25, key.clone())], "the start value, under the gesture's key");

        let other: EditEvents<f64> = EditEvent::cancel(id.next(), CancelReason::Escape, Some(Mixed::Same(0.25))).into();
        assert_ne!(steps(&other, "rack.0.volume").first().and_then(|(_, k)| k.clone()), key, "another gesture has another key");

        for before in [None, Some(Mixed::Mixed)] {
            let cancelled: EditEvents<f64> = EditEvent::cancel(id, CancelReason::Escape, before).into();
            assert!(steps(&cancelled, "rack.0.volume").is_empty(), "a cancel from {before:?} runs nothing");
        }
    }
}
