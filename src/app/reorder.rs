//! The pieces every **live drag-to-reorder** shares (§9): the pane grid, the
//! panels docked in the view, the Media manager's rows and the DAI window's
//! lanes. The motion helpers (`preview_slot`, `glide_to`, `shift_shapes`)
//! are in `util`; here is what the user sees of a drag — one tint and one
//! stroke for the slot an item would land in and for the item held, so the
//! four look alike — and the grid's slot picker.

use super::*;

/// The tint over the slot a held item would land in.
const SLOT_TINT: f32 = 0.15;
/// The outline of that slot.
const SLOT_STROKE: f32 = 1.5;
/// The outline of the item held.
const HELD_STROKE: f32 = 2.0;

/// The slot a held item would land in: left open, tinted and outlined.
pub(super) fn paint_open_slot(painter: &egui::Painter, slot: Rect) {
    painter.rect_filled(slot, 0.0, ACCENT.gamma_multiply(SLOT_TINT));
    painter.rect_stroke(slot, 0.0, (SLOT_STROKE, ACCENT), egui::StrokeKind::Inside);
}

/// The tint alone of that slot: a window held to dock on a side shows no
/// border (`side_dock`).
pub(super) fn paint_slot_tint(painter: &egui::Painter, slot: Rect) {
    painter.rect_filled(slot, 0.0, ACCENT.gamma_multiply(SLOT_TINT));
}

/// The outline of the item held, drawn over its picture.
pub(super) fn paint_held_outline(painter: &egui::Painter, rect: Rect) {
    painter.rect_stroke(rect, 0.0, (HELD_STROKE, ACCENT), egui::StrokeKind::Inside);
}

/// A grid drag in progress: the held item is cell `from` of `cells`, grabbed
/// `grab` from its top-left corner, and the pointer is at `pointer`. Where
/// its picture goes (under the pointer, kept inside the grid) and the cell it
/// would land in (the one nearest its middle).
pub(super) fn grid_drag(
    cells: &[Rect],
    from: usize,
    pointer: Pos2,
    grab: Vec2,
) -> Option<(Pos2, usize)> {
    let size = cells.get(from)?.size();
    let bounds = cells.iter().fold(Rect::NOTHING, |r, c| r.union(*c));
    let hi = (bounds.max - size).max(bounds.min);
    let at = (pointer - grab).clamp(bounds.min, hi);
    let mid = at + size / 2.0;
    let to = (0..cells.len()).min_by(|&a, &b| {
        cells[a]
            .center()
            .distance_sq(mid)
            .total_cmp(&cells[b].center().distance_sq(mid))
    })?;
    Some((at, to))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The held item lands in the cell nearest its middle, and its picture
    /// never leaves the grid.
    #[test]
    fn a_grid_drag_lands_in_the_nearest_cell() {
        let cell = |x: f32, y: f32| Rect::from_min_size(Pos2::new(x, y), Vec2::splat(100.0));
        let cells = [
            cell(0.0, 0.0),
            cell(100.0, 0.0),
            cell(0.0, 100.0),
            cell(100.0, 100.0),
        ];
        let grab = Vec2::splat(50.0);
        assert_eq!(
            grid_drag(&cells, 0, Pos2::new(160.0, 40.0), grab).map(|d| d.1),
            Some(1)
        );
        assert_eq!(
            grid_drag(&cells, 0, Pos2::new(140.0, 160.0), grab).map(|d| d.1),
            Some(3)
        );
        let (at, _) = grid_drag(&cells, 0, Pos2::new(900.0, -50.0), grab).unwrap();
        assert_eq!(at, Pos2::new(100.0, 0.0), "kept inside the grid");
        assert!(grid_drag(&cells, 7, Pos2::ZERO, grab).is_none());
    }
}
