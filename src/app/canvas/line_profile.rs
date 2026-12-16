//! The shift+right-drag intensity-profile line overlay: hit-testing /
//! endpoint-vs-body dragging and the amber segment drawing. Like the stats
//! region the line lives in image space and replicates on every pane; the
//! plot window itself is app/profile.rs.

use crate::app::*;

use super::transform::*;

impl CimApp {
    /// Process the shift+right-drag profile line for pane `idx` and draw it (the
    /// amber segment + endpoint handles), mapped onto this pane. `coord_area`
    /// maps screen↔image; `clip_rect` bounds the visible side / where a drag may
    /// start. The line itself lives in image space, so it replicates on every
    /// pane and can be edited from any of them.
    pub(super) fn line_overlay_for_pane(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        clip_rect: Rect,
        hovered: bool,
    ) {
        self.line_input(ctx, idx, coord_area, clip_rect, hovered);
        self.draw_line_overlay(ui, idx, coord_area, clip_rect);
    }

    /// A plain left click on pane `idx` (`resp`, mapped through `coord_area`):
    /// on a probe (inside a zone, on a line), it selects it. Otherwise, with
    /// the Zone or Line tool picked, off the zone and the line it clears them
    /// both. With the Pipette it pins the pixel clicked.
    pub(super) fn tool_click(
        &mut self,
        ctx: &egui::Context,
        resp: &egui::Response,
        idx: usize,
        coord_area: Rect,
    ) {
        if self.export.selecting
            || !resp.clicked_by(PointerButton::Primary)
            || ctx.input(|i| i.modifiers.ctrl || i.modifiers.alt)
        {
            return;
        }
        let Some(p) = ctx.input(|i| i.pointer.interact_pos()) else {
            return;
        };
        if self.tool == Tool::Pipette {
            self.pin_at_screen(idx, coord_area, p);
            return;
        }
        if let Some(n) = self.probe_at(idx, coord_area, p) {
            self.activate_probe(n);
            return;
        }
        if self.tool == Tool::Pan {
            return;
        }
        let v = *self.view_ref(idx);
        let on_zone = self.stats_region.is_some_and(|reg| {
            let a = v.img_to_screen(reg.min.to_vec2(), coord_area);
            let b = v.img_to_screen(reg.max.to_vec2(), coord_area);
            Rect::from_two_pos(a, b).expand(LINE_HANDLE).contains(p)
        });
        let on_line = self.line_profile.is_some_and(|lp| {
            let a = self.rot_img_to_screen(idx, lp.a.to_vec2(), coord_area);
            let b = self.rot_img_to_screen(idx, lp.b.to_vec2(), coord_area);
            dist_to_segment(p, a, b) <= LINE_HANDLE
        });
        if !on_zone && !on_line {
            self.clear_shapes();
        }
    }

    /// A zone or a line is being drawn or moved.
    pub(in crate::app) fn shape_busy(&self) -> bool {
        self.region_sel.pane.is_some()
            || self.line_sel.grab.is_some()
            || self.stats_edit.resize.is_some()
            || self.stats_edit.grab.is_some()
    }

    /// Remove the statistics zone and the profile line (Escape, or a click off
    /// them with the Zone / Line tool). Not while one is being drawn or moved.
    pub(in crate::app) fn clear_shapes(&mut self) {
        if self.shape_busy() {
            return;
        }
        if self.stats_region.is_some() {
            self.set_stats_region(None);
        }
        self.line_profile = None;
    }

    // ---- right-drag statistics region ------------------------------------
    // ---- shift+right-drag intensity-profile line -------------------------
    /// Draw the profile line and its endpoint handles onto pane `idx`.
    fn draw_line_overlay(&self, ui: &egui::Ui, idx: usize, coord_area: Rect, clip: Rect) {
        let Some(lp) = self.line_profile else { return };
        let sa = self.rot_img_to_screen(idx, lp.a.to_vec2(), coord_area);
        let sb = self.rot_img_to_screen(idx, lp.b.to_vec2(), coord_area);
        let painter = ui.painter_at(clip);
        let (col, dash) = match self.probes.line {
            Some(n) => self.probe_style(n, idx),
            None => (LINE_COL, crate::app::probes::Dash::Solid),
        };
        crate::app::probes::add_dashed(
            &painter,
            vec![sa, sb],
            false,
            Stroke::new(2.0_f32, col),
            dash,
        );
        for p in [sa, sb] {
            painter.circle_filled(p, 4.0, col);
            painter.circle_stroke(p, 4.0, Stroke::new(1.0_f32, Color32::from_black_alpha(180)));
        }
        // The line's length in image pixels (the x1 referential, whatever the
        // zoom), beside its middle on the side away from the line.
        // Only while the pointer is on it here, or it is being drawn or moved.
        let len = (lp.b - lp.a).length();
        let d = sb - sa;
        let on_it = ui
            .ctx()
            .pointer_hover_pos()
            .is_some_and(|p| clip.contains(p) && dist_to_segment(p, sa, sb) <= LINE_HANDLE);
        let held = self.line_sel.grab.is_some() && self.line_sel.pane == Some(idx);
        if d.length() > 1.0 && (on_it || held) {
            let font = egui::FontId::proportional(11.0);
            let galley = painter.layout_no_wrap(format!("{len:.1} px"), font, LINE_COL);
            // The normal that points up the screen, so the label sits above a
            // flat line and never flips under the pointer.
            let mut n = Vec2::new(-d.y, d.x).normalized();
            if n.y > 0.0 {
                n = -n;
            }
            let half = galley.size() / 2.0;
            let off = 6.0 + (n.x.abs() * half.x).max(n.y.abs() * half.y);
            let centre = sa + d / 2.0 + n * off;
            let rect = Rect::from_center_size(centre, galley.size()).expand(2.0);
            painter.rect_filled(rect, 0.0, Color32::from_black_alpha(170));
            painter.galley(rect.min + Vec2::splat(2.0), galley, LINE_COL);
        }
        // The position hovered in the Line-profile plot, echoed back onto the line
        // itself: the plot's x axis is the distance along the line in pixels, so
        // the marker sits at that fraction of the segment.
        if let Some(d) = self.line_hover {
            let len = (lp.b - lp.a).length();
            if len > 0.0 {
                let img = lp.a + (lp.b - lp.a) * (d / len).clamp(0.0, 1.0);
                let p = self.rot_img_to_screen(idx, img.to_vec2(), coord_area);
                painter.circle_filled(p, 4.0, LINE_HOVER_COL);
                painter.circle_stroke(p, 4.0, Stroke::new(1.0_f32, Color32::from_black_alpha(180)));
            }
        }
    }

    /// Track the shift+right drag (or the Line tool's left one): on press, decide whether it grabs an endpoint,
    /// the body, or draws a new line; follow while held; finalize on release
    /// (a near-zero *new* line is discarded). Shift is only needed to *start* a
    /// drag — once one is in flight it runs to the button release, so letting go
    /// of shift early still finishes the line (and `region_input` stays out of
    /// the way for as long as `grab` is set).
    fn line_input(
        &mut self,
        ctx: &egui::Context,
        idx: usize,
        coord_area: Rect,
        hit_rect: Rect,
        hovered: bool,
    ) {
        if self.export.selecting {
            return;
        }
        // With Pan, a left press on the line (or near it) grabs it as the
        // zone's own move area does: an end, or the whole line.
        let grab_left = self.tool == Tool::Pan
            && self.line_sel.grab.is_none()
            && hovered
            && ctx.input(|i| i.pointer.primary_pressed() && !i.modifiers.ctrl && !i.modifiers.alt);
        let pan_grab = if grab_left {
            ctx.input(|i| i.pointer.press_origin())
                .filter(|p| hit_rect.contains(*p))
                .and_then(|p| Some(p).zip(self.line_hit(idx, coord_area, p)))
        } else {
            None
        };
        if self.tool == Tool::Pan && self.line_sel.grab.is_none() {
            let over = ctx.pointer_hover_pos().filter(|p| hit_rect.contains(*p));
            if hovered && over.is_some_and(|p| self.line_hit(idx, coord_area, p).is_some()) {
                ctx.set_cursor_icon(egui::CursorIcon::Grab);
            }
        }
        if let Some((p, grab)) = pan_grab {
            let img = self.rot_screen_to_img(idx, p, coord_area).to_pos2();
            self.line_sel.button = PointerButton::Primary;
            self.line_sel.grab = Some(grab);
            self.line_sel.pane = Some(idx);
            self.line_sel.area = coord_area;
            self.line_sel.last = Some(img);
            return;
        }
        let left = self.tool_start.filter(|_| self.tool == Tool::Line);
        if self.line_sel.grab.is_none() {
            self.line_sel.button = match left {
                Some(_) => PointerButton::Primary,
                None => PointerButton::Secondary,
            };
        }
        let button = self.line_sel.button;
        let down = ctx.input(|i| i.pointer.button_down(button));
        // The Line tool's left-drag starts where it was pressed, without Shift.
        let start = left.is_some() || ctx.input(|i| i.modifiers.shift);
        let pos = left.or_else(|| ctx.input(|i| i.pointer.interact_pos()));
        match self.line_sel.grab {
            None => {
                // Never while a stats-zone drag is going: pressing shift once
                // that drag started must not draw a line on top of it (the
                // zone's own input likewise ignores a press while a line drag
                // is going), so one gesture makes one or the other.
                if !(start && down && hovered) || self.region_sel.pane.is_some() {
                    return;
                }
                let Some(p) = pos.filter(|p| hit_rect.contains(*p)) else {
                    return;
                };
                let img = self.rot_screen_to_img(idx, p, coord_area).to_pos2();
                // Grab an existing endpoint / body when the press lands on it,
                // otherwise start a fresh line anchored here.
                let grab = self
                    .line_hit(idx, coord_area, p)
                    .unwrap_or(LineGrab::New(img));
                if let LineGrab::New(anchor) = grab {
                    self.probes.expect_line(); // a drawing is a new probe
                    self.line_profile = Some(LineProfile { a: anchor, b: img });
                }
                self.line_sel.grab = Some(grab);
                self.line_sel.pane = Some(idx);
                self.line_sel.area = coord_area;
                self.line_sel.last = Some(img);
            }
            Some(grab) if self.line_sel.pane == Some(idx) => {
                if !down {
                    self.finalize_line();
                    return;
                }
                let Some(p) = pos else { return };
                let img = self.rot_screen_to_img(idx, p, self.line_sel.area).to_pos2();
                if let Some(lp) = self.line_profile.as_mut() {
                    match grab {
                        LineGrab::Start => lp.a = img,
                        LineGrab::End | LineGrab::New(_) => lp.b = img,
                        LineGrab::Body => {
                            if let Some(last) = self.line_sel.last {
                                let d = img - last;
                                lp.a += d;
                                lp.b += d;
                            }
                        }
                    }
                }
                self.line_sel.last = Some(img);
            }
            _ => {}
        }
    }

    /// What a press at screen point `p` of pane `idx` grabs of the line: an
    /// end, or the whole line (within [`LINE_HANDLE`] of it).
    fn line_hit(&self, idx: usize, coord_area: Rect, p: Pos2) -> Option<LineGrab> {
        let lp = self.line_profile?;
        let sa = self.rot_img_to_screen(idx, lp.a.to_vec2(), coord_area);
        let sb = self.rot_img_to_screen(idx, lp.b.to_vec2(), coord_area);
        if (p - sa).length() <= LINE_HANDLE {
            Some(LineGrab::Start)
        } else if (p - sb).length() <= LINE_HANDLE {
            Some(LineGrab::End)
        } else if dist_to_segment(p, sa, sb) <= LINE_HANDLE {
            Some(LineGrab::Body)
        } else {
            None
        }
    }

    /// End a profile-line drag; a *new* line dragged out to near-zero length is
    /// discarded (so a stray shift+right-click doesn't leave a dot behind).
    fn finalize_line(&mut self) {
        let grab = self.line_sel.grab.take();
        self.line_sel.pane = None;
        self.line_sel.last = None;
        if matches!(grab, Some(LineGrab::New(_))) {
            if let Some(lp) = self.line_profile {
                if (lp.a - lp.b).length() < 2.0 {
                    self.line_profile = None;
                }
            }
        }
    }
}
