//! The x-axis zoom the comparison plots share (Measure, Line profile, Zone
//! statistics), with the DAI graph's gestures: the wheel zooms about the
//! cursor, a drag pans, a right-drag (or Shift + drag) zooms to the part
//! selected, and zooming all the way out — or [`PlotZoom::whole_button`] —
//! shows the whole axis again. The DAI graph's frames go through it too, with
//! its **Follow** as an [`Gestures::anchor`] and its other drags (lanes,
//! filter limits) turning [`Gestures::pan`] off.

use super::*;

/// Pixels of drag below which a right-drag is a click, not a selection.
pub(super) const MIN_SELECT_PX: f32 = 4.0;

/// What a plot changes of the gestures [`PlotZoom::interact_with`] applies.
#[derive(Clone, Copy, Debug)]
pub(super) struct Gestures {
    /// A point the view stays centred on (the DAI graph's **Follow**: the
    /// playhead): the wheel zooms about it, and a selection sets the width
    /// only. `None`: the wheel zooms about the cursor, a selection is the view.
    pub anchor: Option<f64>,
    /// A primary drag pans. Off while it drags something else on the plot.
    pub pan: bool,
}

impl Default for Gestures {
    fn default() -> Self {
        Self {
            anchor: None,
            pan: true,
        }
    }
}

/// What [`PlotZoom::interact_with`] did this pass.
#[derive(Clone, Copy, Debug)]
pub(super) struct Interacted {
    /// The range to draw.
    pub view: (f64, f64),
    /// A drag panned the view (away from any anchor).
    pub panned: bool,
}

/// A plot's visible x range, in the axis' own units.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct PlotZoom {
    /// `None` = the whole axis. Kept as the user left it: an axis that shrinks
    /// for a while (a frame with a narrower zone) only clamps what is shown.
    range: Option<(f64, f64)>,
    /// Where the selection being dragged started.
    select_from: Option<f64>,
}

impl PlotZoom {
    pub fn zoomed(&self) -> bool {
        self.range.is_some()
    }

    /// A selection is being dragged: the plot shows no hover meanwhile.
    pub fn selecting(&self) -> bool {
        self.select_from.is_some()
    }

    /// The range to draw of the axis `full`.
    fn view(&self, full: (f64, f64), min_span: f64) -> (f64, f64) {
        self.range
            .map_or(full, |(lo, hi)| clamp_to(lo, hi, full, min_span))
    }

    fn set(&mut self, lo: f64, hi: f64, full: (f64, f64), min_span: f64) {
        let r = clamp_to(lo, hi, full, min_span);
        self.range = (r != full).then_some(r);
    }

    /// Apply this pass's gestures on `resp` (which must sense click and drag)
    /// to the axis drawn across `plot`, and return the range to draw.
    pub fn interact(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        plot: Rect,
        full: (f64, f64),
        min_span: f64,
    ) -> (f64, f64) {
        let g = Gestures::default();
        self.interact_with(ui, resp, plot, full, min_span, g).view
    }

    /// [`Self::interact`], with what the plot changes of the gestures (`g`).
    pub fn interact_with(
        &mut self,
        ui: &egui::Ui,
        resp: &egui::Response,
        plot: Rect,
        full: (f64, f64),
        min_span: f64,
        g: Gestures,
    ) -> Interacted {
        let before = self.range;
        let mut panned = false;
        let (lo, hi) = self.view(full, min_span);
        let per_px = (hi - lo) / plot.width().max(1.0) as f64;
        let x_at = |x: f32| lo + (x.clamp(plot.left(), plot.right()) - plot.left()) as f64 * per_px;

        if let Some(p) = resp.hover_pos().filter(|p| plot.contains(*p)) {
            let d = ui.input(|i| {
                let s = raw_scroll(i);
                s.y + s.x
            });
            if d != 0.0 {
                let c = g.anchor.unwrap_or_else(|| x_at(p.x));
                let f = (-d as f64 * 0.0025).exp();
                self.set(c - (c - lo) * f, c + (hi - c) * f, full, min_span);
                // The wheel is the plot's: a docked panel doesn't scroll too.
                ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
            }
        }
        let shift = ui.input(|i| i.modifiers.shift);
        if resp.drag_started_by(PointerButton::Secondary)
            || (shift && resp.drag_started_by(PointerButton::Primary))
        {
            self.select_from = ui.input(|i| i.pointer.press_origin()).map(|p| x_at(p.x));
        } else if g.pan && resp.dragged_by(PointerButton::Primary) && self.select_from.is_none() {
            let dx = resp.drag_delta().x as f64 * per_px;
            if dx != 0.0 {
                self.set(lo - dx, hi - dx, full, min_span);
                panned = true;
            }
        }
        if resp.drag_stopped() {
            if let (Some(a), Some(p)) = (self.select_from.take(), resp.interact_pointer_pos()) {
                let b = x_at(p.x);
                if (b - a).abs() >= MIN_SELECT_PX as f64 * per_px {
                    let (a, b) = match g.anchor {
                        Some(c) => {
                            let half = (a - b).abs() / 2.0;
                            (c - half, c + half)
                        }
                        None => (a.min(b), a.max(b)),
                    };
                    self.set(a, b, full, min_span);
                }
            }
        } else if !resp.dragged() {
            self.select_from = None; // a drag that ended elsewhere
        }
        if self.range != before {
            // What was prepared for the old range (the zone's bins) is redone.
            ui.ctx().request_repaint();
        }
        Interacted {
            view: self.view(full, min_span),
            panned,
        }
    }

    /// Keep the view's width, centred on `c` (a zoomed one: the whole axis
    /// stays whole).
    pub fn centre_on(&mut self, c: f64, full: (f64, f64), min_span: f64) {
        if let Some((lo, hi)) = self.range {
            let half = (hi - lo) / 2.0;
            self.set(c - half, c + half, full, min_span);
        }
    }

    /// The band being selected, over the plot drawn on `view`.
    pub fn paint_band(&self, ui: &egui::Ui, plot: Rect, view: (f64, f64)) {
        let (Some(a), Some(p)) = (self.select_from, ui.ctx().pointer_latest_pos()) else {
            return;
        };
        let x = plot.left() + ((a - view.0) / (view.1 - view.0)) as f32 * plot.width();
        let (x0, x1) = (x.min(p.x).max(plot.left()), x.max(p.x).min(plot.right()));
        paint_band(&ui.painter_at(plot), x0..=x1, plot.top()..=plot.bottom());
    }

    /// The button showing the whole axis again, greyed while it already is.
    pub fn whole_button(&mut self, ui: &mut egui::Ui) {
        if whole_button(ui, self.zoomed()) {
            *self = Self::default();
        }
    }

    /// The row over a plot: `note` at the left, cut to the room left by the
    /// **Whole axis** button at the right.
    pub fn top_row(&mut self, ui: &mut egui::Ui, note: egui::RichText) {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.whole_button(ui);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(note).truncate());
                });
            });
        });
    }
}

/// The **Whole axis** button, greyed unless `zoomed`; whether it was clicked.
pub(super) fn whole_button(ui: &mut egui::Ui, zoomed: bool) -> bool {
    ui.add_enabled(zoomed, egui::Button::new(t!("plot.whole")))
        .on_hover_text(t!("plot.whole_hover"))
        .on_disabled_hover_text(t!("plot.zoom_hint"))
        .clicked()
}

/// The tint over a part being selected.
pub(super) fn paint_band(
    p: &egui::Painter,
    x: std::ops::RangeInclusive<f32>,
    y: std::ops::RangeInclusive<f32>,
) {
    p.rect_filled(Rect::from_x_y_ranges(x, y), 0.0, crate::app::SELECT_BAND);
}

/// `[lo, hi]` kept inside `full` and at least `min_span` wide (or the whole of
/// `full`, when that is narrower), shifted rather than squashed at an end.
pub(super) fn clamp_to(lo: f64, hi: f64, full: (f64, f64), min_span: f64) -> (f64, f64) {
    let (min, max) = full;
    let whole = max - min;
    let w = (hi - lo).clamp(min_span.min(whole), whole);
    if w >= whole {
        return full;
    }
    let lo = ((lo + hi) / 2.0 - w / 2.0).clamp(min, max - w);
    (lo, lo + w)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plot() -> Rect {
        Rect::from_min_size(Pos2::ZERO, Vec2::new(200.0, 100.0))
    }

    /// One pass of a 200 px wide plot of `0..=100` fed `events`.
    fn pass(ctx: &egui::Context, z: &mut PlotZoom, events: Vec<egui::Event>) -> (f64, f64) {
        let input = egui::RawInput {
            screen_rect: Some(plot()),
            events,
            ..Default::default()
        };
        let mut view = (0.0, 0.0);
        let mut out = ctx.run_ui(input, |ui| {
            let resp = ui.interact(plot(), Id::unique("plot"), Sense::click_and_drag());
            view = z.interact(ui, &resp, plot(), (0.0, 100.0), 4.0);
        });
        out.textures_delta.clear(); // nothing is painted
        view
    }

    fn drag(ctx: &egui::Context, z: &mut PlotZoom, button: PointerButton, from: f32, to: f32) {
        let at = |x: f32| Pos2::new(x, 50.0);
        let press = |x: f32, pressed: bool| egui::Event::PointerButton {
            pos: at(x),
            button,
            pressed,
            modifiers: Default::default(),
        };
        pass(ctx, z, vec![egui::Event::PointerMoved(at(from))]);
        pass(ctx, z, vec![press(from, true)]);
        pass(ctx, z, vec![egui::Event::PointerMoved(at(to))]);
        pass(ctx, z, vec![press(to, false)]);
        pass(ctx, z, vec![]);
    }

    #[test]
    fn right_drag_zooms_and_a_drag_pans() {
        let ctx = egui::Context::default();
        let mut z = PlotZoom::default();
        drag(&ctx, &mut z, PointerButton::Primary, 50.0, 90.0);
        assert!(!z.zoomed(), "nothing to pan on the whole axis");
        drag(&ctx, &mut z, PointerButton::Secondary, 100.0, 101.0);
        assert!(!z.zoomed(), "a right-click selects nothing");
        // Either way round, from the press itself.
        drag(&ctx, &mut z, PointerButton::Secondary, 120.0, 40.0);
        assert_eq!(z.range, Some((20.0, 60.0)));
        assert!(!z.selecting());
        drag(&ctx, &mut z, PointerButton::Primary, 150.0, 100.0);
        assert_eq!(z.range, Some((30.0, 70.0)));
    }

    #[test]
    fn the_wheel_zooms_about_the_cursor_and_back_out() {
        let ctx = egui::Context::default();
        let mut z = PlotZoom::default();
        let wheel = |y: f32| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: Vec2::new(0.0, y),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Default::default(),
        };
        let over = egui::Event::PointerMoved(Pos2::new(50.0, 50.0));
        pass(&ctx, &mut z, vec![over]);
        pass(&ctx, &mut z, vec![]);
        let (lo, hi) = pass(&ctx, &mut z, vec![wheel(200.0)]);
        assert!(hi - lo < 70.0);
        assert!((lo + (hi - lo) * 0.25 - 25.0).abs() < 1e-6, "{lo}..{hi}");
        pass(&ctx, &mut z, vec![wheel(-2000.0)]);
        assert!(!z.zoomed(), "all the way out is the whole axis");
    }

    /// Following an anchor, a selection sets the width about it and a drag
    /// says it panned; with panning off, a drag moves nothing.
    #[test]
    fn an_anchor_keeps_the_view_on_it() {
        let ctx = egui::Context::default();
        let mut z = PlotZoom::default();
        let g = Gestures {
            anchor: Some(50.0),
            pan: false,
        };
        let at = |x: f32| Pos2::new(x, 50.0);
        let press = |b, x: f32, pressed| egui::Event::PointerButton {
            pos: at(x),
            button: b,
            pressed,
            modifiers: Default::default(),
        };
        let run = |z: &mut PlotZoom, g: Gestures, events: Vec<egui::Event>| {
            let input = egui::RawInput {
                screen_rect: Some(plot()),
                events,
                ..Default::default()
            };
            let mut did = None;
            let mut out = ctx.run_ui(input, |ui| {
                let resp = ui.interact(plot(), Id::unique("plot"), Sense::click_and_drag());
                did = Some(z.interact_with(ui, &resp, plot(), (0.0, 100.0), 4.0, g));
            });
            out.textures_delta.clear();
            did.unwrap()
        };
        let s = PointerButton::Secondary;
        run(&mut z, g, vec![egui::Event::PointerMoved(at(20.0))]);
        run(&mut z, g, vec![press(s, 20.0, true)]);
        run(&mut z, g, vec![egui::Event::PointerMoved(at(60.0))]);
        run(&mut z, g, vec![press(s, 60.0, false)]);
        assert_eq!(z.range, Some((40.0, 60.0)), "20 wide, about the anchor");
        let p = PointerButton::Primary;
        run(&mut z, g, vec![press(p, 100.0, true)]);
        run(&mut z, g, vec![egui::Event::PointerMoved(at(160.0))]);
        run(&mut z, g, vec![press(p, 160.0, false)]);
        assert_eq!(z.range, Some((40.0, 60.0)), "no pan while it is off");
        let g = Gestures { pan: true, ..g };
        run(&mut z, g, vec![press(p, 100.0, true)]);
        let moved = run(&mut z, g, vec![egui::Event::PointerMoved(at(140.0))]);
        assert!(moved.panned && z.range.unwrap().0 < 40.0);
        run(&mut z, g, vec![press(p, 140.0, false)]);
        z.centre_on(80.0, (0.0, 100.0), 4.0);
        let (lo, hi) = z.range.unwrap();
        assert!((lo - 70.0).abs() < 1e-9 && (hi - 90.0).abs() < 1e-9);
    }

    /// An axis that shrinks, then grows back, finds the zoom where it was.
    #[test]
    fn a_shorter_axis_only_clamps_what_is_shown() {
        let z = PlotZoom {
            range: Some((60.0, 80.0)),
            select_from: None,
        };
        assert_eq!(z.view((0.0, 70.0), 4.0), (50.0, 70.0));
        assert_eq!(z.view((0.0, 10.0), 4.0), (0.0, 10.0));
        assert_eq!(z.view((0.0, 100.0), 4.0), (60.0, 80.0));
    }
}
