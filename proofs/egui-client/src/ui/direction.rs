//! Direction-aware layout helpers for the egui shell.
//!
//! egui 0.37 has no text-direction setting, but its `horizontal` layouts already follow
//! the parent layout (`Layout::prefer_right_to_left`). The shell therefore opens an
//! explicit right-to-left container when the interface language is right-to-left, and
//! the helpers here choose the matching layout wherever a direction is hard-coded.
//!
//! Everything that can be decided from a [`Direction`] value alone is a `*_for` function
//! with a unit test; the plain functions read the active language.

use egui::{Align, Align2, FocusDirection, Layout, Rect};
use kattri_client_core::focus::NavAction;
use kattri_i18n::Direction;

/// Direction of the active interface language.
pub(crate) fn direction() -> Direction {
    super::localization::direction()
}

/// True when the interface language is written right to left.
pub(crate) fn is_rtl() -> bool {
    direction().is_rtl()
}

// ---- layout ----

/// Horizontal layout in reading order: left to right in LTR, right to left in RTL.
pub(crate) fn horizontal(align: Align) -> Layout {
    horizontal_for(direction(), align)
}

pub(crate) fn horizontal_for(direction: Direction, align: Align) -> Layout {
    match direction {
        Direction::Ltr => Layout::left_to_right(align),
        Direction::Rtl => Layout::right_to_left(align),
    }
}

/// Horizontal layout for the visual end of a line: the opposite of [`horizontal`].
pub(crate) fn trailing(align: Align) -> Layout {
    trailing_for(direction(), align)
}

pub(crate) fn trailing_for(direction: Direction, align: Align) -> Layout {
    match direction {
        Direction::Ltr => Layout::right_to_left(align),
        Direction::Rtl => Layout::left_to_right(align),
    }
}

/// Vertical layout aligned to the start edge: left in LTR, right in RTL.
pub(crate) fn vertical() -> Layout {
    vertical_for(direction())
}

pub(crate) fn vertical_for(direction: Direction) -> Layout {
    Layout::top_down(match direction {
        Direction::Ltr => Align::Min,
        Direction::Rtl => Align::Max,
    })
}

// ---- navigation ----

/// The logical navigation action for a physical Left/Right press.
///
/// The focus graph and the media rows index items in reading order, so in RTL the physical
/// Left key must move to the next index and Right to the previous one. Up, Down and the
/// non-directional actions pass through.
pub(crate) fn logical(action: NavAction) -> NavAction {
    logical_for(direction(), action)
}

pub(crate) fn logical_for(direction: Direction, action: NavAction) -> NavAction {
    match (direction, action) {
        (Direction::Rtl, NavAction::Left) => NavAction::Right,
        (Direction::Rtl, NavAction::Right) => NavAction::Left,
        (_, other) => other,
    }
}

/// egui focus move for a navigation action. Focus moves by visual position, so it is
/// not mirrored: in RTL the widget to the visual left is the next one in reading order.
pub(crate) fn focus_direction(action: NavAction) -> Option<FocusDirection> {
    match action {
        NavAction::Up => Some(FocusDirection::Up),
        NavAction::Down => Some(FocusDirection::Down),
        NavAction::Left => Some(FocusDirection::Left),
        NavAction::Right => Some(FocusDirection::Right),
        _ => None,
    }
}

// ---- text and icons ----

/// The Back arrow in reading order.
pub(crate) fn back_glyph() -> &'static str {
    back_glyph_for(direction())
}

pub(crate) fn back_glyph_for(direction: Direction) -> &'static str {
    match direction {
        Direction::Ltr => "←",
        Direction::Rtl => "→",
    }
}

pub(crate) fn text_align_for(direction: Direction) -> Align {
    match direction {
        Direction::Ltr => Align::LEFT,
        Direction::Rtl => Align::RIGHT,
    }
}

/// Anchor for text drawn at the start edge of a rect.
pub(crate) fn start_anchor() -> Align2 {
    start_anchor_for(direction())
}

pub(crate) fn start_anchor_for(direction: Direction) -> Align2 {
    match direction {
        Direction::Ltr => Align2::LEFT_CENTER,
        Direction::Rtl => Align2::RIGHT_CENTER,
    }
}

/// Anchor for editable text at the start edge (egui's `TextEdit::align`).
pub(crate) fn text_edit_anchor() -> Align2 {
    text_edit_anchor_for(direction())
}

pub(crate) fn text_edit_anchor_for(direction: Direction) -> Align2 {
    match direction {
        Direction::Ltr => Align2::LEFT_TOP,
        Direction::Rtl => Align2::RIGHT_TOP,
    }
}

// ---- geometry ----

/// X of the start edge of `rect`, inset by `inset`.
pub(crate) fn start_x(rect: Rect, inset: f32) -> f32 {
    start_x_for(direction(), rect, inset)
}

pub(crate) fn start_x_for(direction: Direction, rect: Rect, inset: f32) -> f32 {
    match direction {
        Direction::Ltr => rect.left() + inset,
        Direction::Rtl => rect.right() - inset,
    }
}

/// X of the end edge of `rect`, inset by `inset`.
pub(crate) fn end_x(rect: Rect, inset: f32) -> f32 {
    end_x_for(direction(), rect, inset)
}

pub(crate) fn end_x_for(direction: Direction, rect: Rect, inset: f32) -> f32 {
    match direction {
        Direction::Ltr => rect.right() - inset,
        Direction::Rtl => rect.left() + inset,
    }
}

/// Left edge of a `width`-wide box placed against the start edge, inset by `inset`.
pub(crate) fn start_box_left(rect: Rect, inset: f32, width: f32) -> f32 {
    start_box_left_for(direction(), rect, inset, width)
}

pub(crate) fn start_box_left_for(direction: Direction, rect: Rect, inset: f32, width: f32) -> f32 {
    match direction {
        Direction::Ltr => rect.left() + inset,
        Direction::Rtl => rect.right() - inset - width,
    }
}

// ---- horizontal runs (poster rows, tab strips) ----

/// Left edge of item `index` in a horizontal run: items go left to right in LTR and right
/// to left in RTL, and `offset` scrolls the run toward its end.
pub(crate) fn run_item_left_for(
    direction: Direction,
    rect: Rect,
    index: usize,
    step: f32,
    offset: f32,
    item_w: f32,
) -> f32 {
    match direction {
        Direction::Ltr => rect.left() + index as f32 * step - offset,
        Direction::Rtl => rect.right() - item_w - (index as f32 * step - offset),
    }
}

/// Index of the item under `distance`, measured from the run's start edge.
pub(crate) fn run_index_at(
    distance: f32,
    offset: f32,
    count: usize,
    item_w: f32,
    step: f32,
) -> Option<usize> {
    let content = distance + offset;
    if content < 0.0 {
        return None;
    }
    let index = (content / step).floor() as usize;
    let within = content - index as f32 * step;
    (index < count && within <= item_w).then_some(index)
}

/// [`run_index_at`] for a pointer position; the start edge is the right one in RTL.
pub(crate) fn run_pointer_index_for(
    direction: Direction,
    rect: Rect,
    pointer_x: f32,
    offset: f32,
    count: usize,
    item_w: f32,
    step: f32,
) -> Option<usize> {
    let distance = match direction {
        Direction::Ltr => pointer_x - rect.left(),
        Direction::Rtl => rect.right() - pointer_x,
    };
    run_index_at(distance, offset, count, item_w, step)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LTR: Direction = Direction::Ltr;
    const RTL: Direction = Direction::Rtl;

    fn rect() -> Rect {
        Rect::from_min_size(egui::pos2(10.0, 20.0), egui::vec2(100.0, 40.0))
    }

    #[test]
    fn reading_order_layout_flips_with_the_direction() {
        assert_eq!(
            horizontal_for(LTR, Align::Center).main_dir(),
            egui::Direction::LeftToRight
        );
        assert_eq!(
            horizontal_for(RTL, Align::Center).main_dir(),
            egui::Direction::RightToLeft
        );
        assert_eq!(
            trailing_for(LTR, Align::Center).main_dir(),
            egui::Direction::RightToLeft
        );
        assert_eq!(
            trailing_for(RTL, Align::Center).main_dir(),
            egui::Direction::LeftToRight
        );
    }

    #[test]
    fn vertical_layout_aligns_to_the_start_edge() {
        assert_eq!(vertical_for(LTR).cross_align, Align::Min);
        assert_eq!(vertical_for(RTL).cross_align, Align::Max);
    }

    #[test]
    fn left_and_right_swap_only_in_rtl() {
        assert_eq!(logical_for(LTR, NavAction::Left), NavAction::Left);
        assert_eq!(logical_for(LTR, NavAction::Right), NavAction::Right);
        assert_eq!(logical_for(RTL, NavAction::Left), NavAction::Right);
        assert_eq!(logical_for(RTL, NavAction::Right), NavAction::Left);
        for action in [
            NavAction::Up,
            NavAction::Down,
            NavAction::Select,
            NavAction::Back,
        ] {
            assert_eq!(logical_for(RTL, action), action);
        }
    }

    #[test]
    fn focus_moves_stay_visual() {
        // egui moves focus by visual position, which already matches reading order in a
        // mirrored layout: physical Left is the next widget there.
        assert_eq!(focus_direction(NavAction::Left), Some(FocusDirection::Left));
        assert_eq!(
            focus_direction(NavAction::Right),
            Some(FocusDirection::Right)
        );
        assert_eq!(focus_direction(NavAction::Up), Some(FocusDirection::Up));
        assert_eq!(focus_direction(NavAction::Down), Some(FocusDirection::Down));
        assert_eq!(focus_direction(NavAction::Select), None);
    }

    #[test]
    fn rtl_focus_walks_the_row_toward_the_left() {
        use kattri_client_core::focus::{FocusGraph, FocusNode};
        // A mirrored row: index 0 sits at the right edge, centers descending.
        let mut graph = FocusGraph::new(vec![vec![
            FocusNode::new("first", 700.0),
            FocusNode::new("second", 476.0),
            FocusNode::new("third", 252.0),
        ]])
        .expect("unique ids");
        assert_eq!(graph.current().map(|id| id.as_str()), Some("first"));
        // Physical Left means "next in reading order" in RTL.
        assert_eq!(
            graph
                .navigate(logical_for(RTL, NavAction::Left))
                .map(|id| id.as_str().to_owned()),
            Some("second".to_owned())
        );
        assert_eq!(
            graph
                .navigate(logical_for(RTL, NavAction::Left))
                .map(|id| id.as_str().to_owned()),
            Some("third".to_owned())
        );
        assert_eq!(
            graph
                .navigate(logical_for(RTL, NavAction::Right))
                .map(|id| id.as_str().to_owned()),
            Some("second".to_owned())
        );
        // The same physical keys walk the other way in LTR.
        let mut ltr = FocusGraph::new(vec![vec![
            FocusNode::new("first", 100.0),
            FocusNode::new("second", 324.0),
        ]])
        .expect("unique ids");
        assert_eq!(
            ltr.navigate(logical_for(LTR, NavAction::Right))
                .map(|id| id.as_str().to_owned()),
            Some("second".to_owned())
        );
    }

    #[test]
    fn arrows_point_in_reading_order() {
        assert_eq!(back_glyph_for(LTR), "←");
        assert_eq!(back_glyph_for(RTL), "→");
    }

    #[test]
    fn text_anchors_and_geometry_mirror() {
        assert_eq!(text_align_for(LTR), Align::LEFT);
        assert_eq!(text_align_for(RTL), Align::RIGHT);
        assert_eq!(start_anchor_for(LTR), Align2::LEFT_CENTER);
        assert_eq!(start_anchor_for(RTL), Align2::RIGHT_CENTER);
        assert_eq!(text_edit_anchor_for(LTR), Align2::LEFT_TOP);
        assert_eq!(text_edit_anchor_for(RTL), Align2::RIGHT_TOP);

        let rect = rect();
        assert_eq!(start_x_for(LTR, rect, 4.0), 14.0);
        assert_eq!(start_x_for(RTL, rect, 4.0), 106.0);
        assert_eq!(end_x_for(LTR, rect, 4.0), 106.0);
        assert_eq!(end_x_for(RTL, rect, 4.0), 14.0);
        assert_eq!(start_box_left_for(LTR, rect, 4.0, 24.0), 14.0);
        assert_eq!(start_box_left_for(RTL, rect, 4.0, 24.0), 82.0);
    }

    #[test]
    fn run_items_start_at_the_reading_edge() {
        let rect = Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(800.0, 300.0));
        // LTR: index 0 at the left edge, each item one step further right.
        assert_eq!(run_item_left_for(LTR, rect, 0, 224.0, 0.0, 200.0), 100.0);
        assert_eq!(run_item_left_for(LTR, rect, 2, 224.0, 0.0, 200.0), 548.0);
        // RTL: index 0 at the right edge, each item one step further left.
        assert_eq!(run_item_left_for(RTL, rect, 0, 224.0, 0.0, 200.0), 700.0);
        assert_eq!(run_item_left_for(RTL, rect, 2, 224.0, 0.0, 200.0), 252.0);
        // Scrolling moves RTL items the other way.
        assert_eq!(run_item_left_for(RTL, rect, 0, 224.0, 50.0, 200.0), 750.0);
    }

    #[test]
    fn run_hit_testing_counts_from_the_reading_edge() {
        let rect = Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(800.0, 300.0));
        // The same slot math as the row: card 200 wide, 24 gap.
        assert_eq!(run_index_at(10.0, 0.0, 5, 200.0, 224.0), Some(0));
        assert_eq!(run_index_at(210.0, 0.0, 5, 200.0, 224.0), None);
        assert_eq!(run_index_at(229.0, 0.0, 5, 200.0, 224.0), Some(1));
        assert_eq!(run_index_at(10.0, 224.0, 5, 200.0, 224.0), Some(1));
        assert_eq!(run_index_at(-5.0, 0.0, 5, 200.0, 224.0), None);
        // The rightmost slot is item 0 in RTL and the last item in LTR.
        assert_eq!(
            run_pointer_index_for(RTL, rect, 890.0, 0.0, 5, 200.0, 224.0),
            Some(0)
        );
        assert_eq!(
            run_pointer_index_for(LTR, rect, 890.0, 0.0, 5, 200.0, 224.0),
            Some(3)
        );
        assert_eq!(
            run_pointer_index_for(RTL, rect, 110.0, 0.0, 5, 200.0, 224.0),
            Some(3)
        );
    }
}
