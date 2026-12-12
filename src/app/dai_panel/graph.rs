//! The DAI window's graph: a lane per numeric column on one frame axis,
//! zoom and pan, the filter's limits, lanes reordered by their grip.

use super::*;

impl CimApp {
    /// The graph: a lane per column, each on its own y range (its values in
    /// view), all on one frame axis over `x_range` with one playhead. Returns a
    /// clicked frame and a lane dragged by its grip onto another.
    ///
    /// The frames that `pass` the filter are tinted, the line greyed over the
    /// others, and each limit is a dashed line across its column's lane, which
    /// a drag moves.
    ///
    /// The preview's lane is outlined dashed; the pin left of each lane's name
    /// pins or unpins it.
    pub(super) fn draw_dai_graph(&mut self, ui: &mut egui::Ui, g: Graph) -> GraphOut {
        let Graph {
            names,
            keys,
            preview,
            pass,
            avail,
            span,
            current,
        } = g;
        let mut out = GraphOut::default();
        let n = keys.len().max(1);
        let need = n as f32 * LANE_MIN_H + (n - 1) as f32 * LANE_GAP + AXIS_H;
        let size = Vec2::new(ui.available_width(), avail.max(need));
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);
        let lane_h = (rect.height() - AXIS_H - (n - 1) as f32 * LANE_GAP) / n as f32;
        let (left, right) = (rect.left() + 70.0, rect.right() - 10.0);
        if right - left < 10.0 || lane_h < 2.0 * LANE_HEAD {
            return out;
        }
        // Slot `s`'s strip: where the `s`-th lane sits at rest.
        let slot_top = |s: usize| rect.top() + s as f32 * (lane_h + LANE_GAP);
        let slot_rect = |s: usize| {
            Rect::from_min_size(
                Pos2::new(rect.left(), slot_top(s)),
                Vec2::new(rect.width(), lane_h),
            )
        };
        let slot_at = |y: f32| {
            (((y - rect.top()) / (lane_h + LANE_GAP)).floor().max(0.0) as usize).min(n - 1)
        };
        let all_y = rect.top()..=slot_rect(n - 1).bottom();
        let full = (-0.5, span as f64 - 0.5);
        let (mut lo, mut hi) = self.dai_panel.x_range.unwrap_or(full);
        let px_per = |lo: f64, hi: f64| (right - left) as f64 / (hi - lo);
        let x_at = |sx: f32, lo: f64, hi: f64| lo + (sx - left) as f64 / px_per(lo, hi);
        // A lane's handle: the whole gutter left of its plot, under its y labels.
        let grip_in = |r: Rect| {
            Rect::from_min_max(
                Pos2::new(rect.left(), r.top()),
                Pos2::new(left - 1.0, r.bottom()),
            )
        };
        let on_grip = |p: Pos2| n > 1 && (0..n).any(|s| grip_in(slot_rect(s)).contains(p));
        // A lane's pin, at the top left of its gutter (its handle).
        let pin_in = |r: Rect| {
            Rect::from_min_size(
                r.left_top() + Vec2::new(1.0, 1.0),
                Vec2::splat(LANE_HEAD + 2.0),
            )
        };
        let pin_at = |p: Pos2| (0..n).find(|&s| pin_in(slot_rect(s)).contains(p));

        // ---- Interaction: wheel zoom, drag pan, right / Shift drag select,
        // a grip drag reorders the lanes ----
        let shift = ui.input(|i| i.modifiers.shift);
        let now = ui.input(|i| i.time);
        let raw_hover = resp.hover_pos();
        let hover = raw_hover.filter(|p| (left..=right).contains(&p.x));
        let wheel = ui.input(|i| {
            let s = raw_scroll(i);
            s.y + s.x
        });
        // The wheel over a lane's y labels zooms that lane's y axis only
        // (below); over the plots and the frame axis, the frames.
        let y_wheel = raw_hover
            .filter(|p| p.x < left && wheel != 0.0 && self.dai_panel.lane_drag.is_none())
            .map(|p| (slot_at(p.y), p.y));
        if let Some(p) = hover {
            let d = wheel;
            if d != 0.0 {
                // Following, the zoom is about the playhead it stays centred on.
                let anchor = if self.dai_panel.follow {
                    current as f64
                } else {
                    x_at(p.x, lo, hi)
                };
                let f = (-d as f64 * 0.0025).exp();
                let (a, b) =
                    clamp_range(anchor - (anchor - lo) * f, anchor + (hi - anchor) * f, span);
                (lo, hi) = (a, b);
                self.dai_panel.x_range = Some((lo, hi));
            }
        }
        let press = resp.interact_pointer_pos();
        // A limit's line is grabbed where it was last drawn, by where the
        // button went down (the drag starts a few pixels on).
        let limit_at = |limits: &[LimitLine], p: Pos2| {
            let off = |l: &LimitLine| (l.y - p.y).abs();
            limits
                .iter()
                .filter(|l| (left..=right).contains(&p.x) && off(l) <= LIMIT_GRAB)
                .min_by(|a, b| off(a).total_cmp(&off(b)))
                .map(|l| (l.column.clone(), l.upper))
        };
        let over_limit = raw_hover.is_some_and(|p| limit_at(&self.dai_panel.limits, p).is_some());
        if resp.drag_started_by(PointerButton::Primary) && !shift {
            let origin = ui.input(|i| i.pointer.press_origin());
            self.dai_panel.limit_drag = origin.and_then(|p| limit_at(&self.dai_panel.limits, p));
            if let Some(p) = press.filter(|&p| on_grip(p)) {
                let from = slot_at(p.y);
                self.dai_panel.lane_drag = Some(LaneDrag {
                    from,
                    grab: p.y - slot_top(from),
                });
            }
        }
        // Where the dragged lane is drawn (under the pointer, kept inside the
        // graph) and the slot it would land in: the one its middle is over.
        let drag = self
            .dai_panel
            .lane_drag
            .filter(|_| resp.dragged() || resp.drag_stopped())
            .and_then(|d| {
                let p = ui.ctx().pointer_latest_pos()?;
                let top = (p.y - d.grab).clamp(slot_top(0), slot_top(n - 1));
                Some((d.from, top, slot_at(top + lane_h / 2.0)))
            });
        let selecting = resp.dragged_by(PointerButton::Secondary)
            || (shift && resp.dragged_by(PointerButton::Primary));
        if (resp.drag_started_by(PointerButton::Secondary)
            || (shift && resp.drag_started_by(PointerButton::Primary)))
            && press.is_some()
        {
            let p = press.unwrap_or_default();
            self.dai_panel.select_from = Some(x_at(p.x, lo, hi));
        } else if resp.dragged_by(PointerButton::Primary)
            && self.dai_panel.select_from.is_none()
            && self.dai_panel.lane_drag.is_none()
            && self.dai_panel.limit_drag.is_none()
        {
            let dx = resp.drag_delta().x as f64 / px_per(lo, hi);
            if dx != 0.0 {
                self.dai_panel.follow = false; // panning away from the playhead
                (lo, hi) = clamp_range(lo - dx, hi - dx, span);
                self.dai_panel.x_range = Some((lo, hi));
            }
        }
        let pointer_x = press.map(|p| x_at(p.x, lo, hi));
        if resp.drag_stopped() {
            if self.dai_panel.lane_drag.take().is_some() {
                // The lanes glide from where the drag left them into place.
                self.dai_panel.lane_settle = now + GLIDE as f64;
                if let Some((from, _, to)) = drag.filter(|&(from, _, to)| to != from) {
                    out.reorder = Some((from, to));
                }
            }
            if let (Some(a), Some(b)) = (self.dai_panel.select_from.take(), pointer_x) {
                if ((b - a) * px_per(lo, hi)).abs() as f32 >= MIN_SELECT_PX {
                    // Following, the selection sets the width; the playhead
                    // stays the centre.
                    let (a, b) = match self.dai_panel.follow {
                        true => {
                            let (c, half) = (current as f64, (a - b).abs() / 2.0);
                            (c - half, c + half)
                        }
                        false => (a.min(b), a.max(b)),
                    };
                    (lo, hi) = clamp_range(a, b, span);
                    self.dai_panel.x_range = Some((lo, hi));
                }
            }
        }
        if !resp.dragged() && !resp.drag_stopped() {
            self.dai_panel.lane_drag = None; // a drag that ended elsewhere
        }
        // During the drag (not the release frame, where it is the drop).
        let dragging = drag.filter(|_| !resp.drag_stopped());
        if self
            .dai_panel
            .x_range
            .is_some_and(|r| r == clamp_range(full.0, full.1, span))
        {
            self.dai_panel.x_range = None; // zoomed all the way out: the default
        }
        if let Some(k) = press.filter(|_| resp.clicked()).and_then(pin_at) {
            out.pin = Some(k);
        } else if resp.clicked() && !press.is_some_and(on_grip) {
            if let Some(x) = pointer_x {
                out.jump = Some((x.round().max(0.0) as usize).min(span - 1));
            }
        }

        // ---- Where each lane is drawn: its slot at rest; while a lane is
        // dragged, the others in the slots the drop would give them, so the
        // gap left open is where it lands — every move animated, keyed by the
        // column's name so it carries across the reorder ----
        let glide = dragging.is_some() || now < self.dai_panel.lane_settle;
        let tops: Vec<f32> = (0..n)
            .map(|k| {
                let (target, time) = match drag {
                    Some((from, top, _)) if k == from => (top, 0.0),
                    Some((from, _, to)) => (slot_top(preview_slot(k, from, to)), GLIDE),
                    None => (slot_top(k), if glide { GLIDE } else { 0.0 }),
                };
                let id = egui::Id::unique(("dai_lane", names.get(k).copied().unwrap_or("")));
                ui.ctx().animate_value_with_time(id, target, time)
            })
            .collect();
        let lane_rect = |k: usize| {
            Rect::from_min_size(
                Pos2::new(rect.left(), tops[k]),
                Vec2::new(rect.width(), lane_h),
            )
        };
        let plot_in = |r: Rect| {
            Rect::from_min_max(
                Pos2::new(left, r.top() + LANE_HEAD),
                Pos2::new(right, r.bottom() - 4.0),
            )
        };

        // ---- Frames in view, the shared x axis ----
        let first = lo.ceil().max(0.0) as usize;
        let last = (hi.floor().max(0.0) as usize).min(span - 1);

        // ---- Each lane's y range: the one its axis was zoomed to, else a
        // text column's every category, else the values in view ----
        let mut ranges: Vec<(f64, f64)> = (0..n)
            .map(|k| {
                let name = names.get(k).copied().unwrap_or("");
                if let Some((_, r)) = self.dai_panel.y_zoom.iter().find(|(c, _)| c == name) {
                    return *r;
                }
                match self
                    .dai_panel
                    .series
                    .iter()
                    .find(|(s, _)| Some(s) == keys.get(k))
                {
                    Some((_, s)) => match &s.cats {
                        Some(c) => (-0.5, c.len().max(1) as f64 - 0.5),
                        None => {
                            let at = (first.min(last), last);
                            match s.range.get().filter(|(k, _)| *k == at) {
                                Some((_, r)) => r,
                                None => {
                                    let r = y_range(&s.values[at.0..=at.1]);
                                    s.range.set(Some((at, r)));
                                    r
                                }
                            }
                        }
                    },
                    None => (0.0, 1.0),
                }
            })
            .collect();
        if let Some((k, y)) = y_wheel {
            let plot = plot_in(slot_rect(k));
            let (a, b) = ranges[k];
            let anchor = a + ((plot.bottom() - y) / plot.height()).clamp(0.0, 1.0) as f64 * (b - a);
            let f = (-wheel as f64 * 0.0025).exp();
            let r = (anchor - (anchor - a) * f, anchor + (b - anchor) * f);
            if r.1 - r.0 > 1e-9 * (1.0 + r.0.abs().max(r.1.abs()))
                && r.0.is_finite()
                && r.1.is_finite()
            {
                ranges[k] = r;
                let name = names[k].to_owned();
                self.dai_panel.y_zoom.retain(|(c, _)| *c != name);
                self.dai_panel.y_zoom.push((name, r));
            }
        }
        // ---- The filter's limits, the one held following the pointer ----
        if resp.drag_stopped() || !resp.dragged() {
            self.dai_panel.limit_drag = None;
        }
        if let (Some((name, upper)), Some(p)) = (self.dai_panel.limit_drag.clone(), press) {
            let lane = names.iter().position(|n| **n == *name);
            if let (Some(k), Some(cond)) = (lane, self.dai_filter.conds.get_mut(&name)) {
                let plot = plot_in(slot_rect(k));
                let (a, b) = ranges[k];
                let t = ((plot.bottom() - p.y) / plot.height()).clamp(0.0, 1.0) as f64;
                let int = (self.dai_panel.series.iter()).any(|(s, v)| *s == keys[k] && v.int);
                let text = limit_text(a + t * (b - a), (b - a) / plot.height() as f64, int);
                *(if upper { &mut cond.hi } else { &mut cond.lo }) = text;
                self.dai_filter.off = false;
                ui.ctx().request_repaint_of(egui::ViewportId::ROOT);
            }
        }
        let mut limits: Vec<LimitLine> = Vec::new();
        for (k, key) in keys.iter().enumerate() {
            let range = (self.dai_filter.column(key.pane, names[k]))
                .is_some_and(|info| info.kind == Kind::Range);
            let cond = self.dai_filter.conds.get(names[k]);
            let Some(cond) = cond.filter(|c| range && c.mode != Mode::Any) else {
                continue;
            };
            let (plot, (a, b)) = (plot_in(slot_rect(k)), ranges[k]);
            for (upper, text) in [(false, &cond.lo), (true, &cond.hi)] {
                let Some(v) = number(text).filter(|v| (a..=b).contains(v)) else {
                    continue;
                };
                let at_most = upper == (cond.mode == Mode::Inside);
                limits.push(LimitLine {
                    lane: k,
                    column: names[k].to_owned(),
                    upper,
                    y: plot.bottom() - ((v - a) / (b - a)) as f32 * plot.height(),
                    label: format!("{} {}", if at_most { "≤" } else { "≥" }, text.trim()),
                });
            }
        }
        let sx = |x: f64| left + ((x - lo) * px_per(lo, hi)) as f32;
        let spans = pass.map(|p| p.spans((lo, hi), sx));
        let grid = Color32::from_gray(40);
        let axis = Color32::from_gray(150);
        let font = FontId::proportional(10.0);
        painter.rect_filled(rect, 0.0, Color32::from_gray(27));
        let xticks = nice_ticks(lo.max(0.0), hi, 8);
        let ticks: Vec<(f64, f32)> = xticks
            .values
            .iter()
            .filter(|&&v| v.fract() == 0.0 && v >= lo && v <= hi) // frames are whole
            .map(|&v| (v, sx(v)))
            .collect();
        let xs: Vec<f32> = ticks.iter().map(|&(_, x)| x).collect();
        for &(v, x) in &ticks {
            painter.text(
                Pos2::new(x, *all_y.end() + 3.0),
                Align2::CENTER_TOP,
                fmt_tick(v, xticks.step),
                font.clone(),
                axis,
            );
        }
        // The frame the readouts give: the hovered one, else the playhead's.
        let read_f = match hover.filter(|_| !selecting && dragging.is_none()) {
            Some(p) => (x_at(p.x, lo, hi).round().max(0.0) as usize).min(span - 1),
            None => current.min(span - 1),
        };
        let cur_x = sx(current as f64);
        let playhead_in_view = (left..=right).contains(&cur_x);

        // ---- One lane: background, its own y axis, the series, name and
        // readout, and its stretch of the playhead ----
        let draw_lane = |k: usize, lifted: bool| {
            let lane = lane_rect(k);
            let plot = plot_in(lane);
            painter.rect_filled(lane, 0.0, Color32::from_gray(16));
            // The gutter is the lane's handle: lit under the pointer, with its
            // grip at the left edge.
            if n > 1 {
                let g = grip_in(lane);
                let hot =
                    lifted || (dragging.is_none() && raw_hover.is_some_and(|p| g.contains(p)));
                if hot {
                    painter.rect_filled(g, 0.0, Color32::from_gray(30));
                }
                painter.text(
                    Pos2::new(g.left() + 4.0, g.center().y),
                    Align2::LEFT_CENTER,
                    "⠿",
                    FontId::proportional(12.0),
                    if hot { TEXT_BUTTON_HOVER } else { axis },
                );
            }
            for &(x0, x1, ..) in spans.iter().flatten() {
                painter.rect_filled(
                    Rect::from_x_y_ranges(x0..=x1.min(right), lane.y_range()),
                    0.0,
                    pass_tint(),
                );
            }
            for &x in &xs {
                painter.line_segment(
                    [Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())],
                    (1.0, grid),
                );
            }
            let Some((_, series)) = self.dai_panel.series.iter().find(|(s, _)| *s == keys[k])
            else {
                return;
            };
            let values = &series.values;
            let env = Some(&series.env);
            let cats = series.cats.as_deref();
            if cats.is_some_and(<[String]>::is_empty) {
                painter.text(
                    plot.center(),
                    Align2::CENTER_CENTER,
                    t!("dai.too_many_categories", n = MAX_CATEGORIES),
                    font.clone(),
                    axis,
                );
            }
            // A text column's axis holds every category, whatever is in view.
            let (ymin, ymax) = ranges[k];
            let sy = |y: f64| plot.bottom() - ((y - ymin) / (ymax - ymin)) as f32 * plot.height();
            let ticks: Vec<(f64, String)> = match cats {
                Some(c) => {
                    // Every category when they fit, else every `step`-th.
                    let fit = (plot.height() / 12.0).max(1.0) as usize;
                    let step = c.len().div_ceil(fit).max(1);
                    let room = left - rect.left() - 24.0;
                    c.iter()
                        .enumerate()
                        .step_by(step)
                        .map(|(i, name)| (i as f64, elide(&painter, name, &font, room)))
                        .collect()
                }
                None => {
                    let yticks =
                        nice_ticks(ymin, ymax, ((plot.height() / 28.0) as usize).clamp(2, 6));
                    yticks
                        .values
                        .iter()
                        .map(|&v| (v, fmt_tick(v, yticks.step)))
                        .collect()
                }
            };
            for (v, label) in ticks {
                let y = sy(v);
                if y < plot.top() - 0.5 || y > plot.bottom() + 0.5 {
                    continue;
                }
                painter.line_segment(
                    [Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)],
                    (1.0, grid),
                );
                painter.text(
                    Pos2::new(plot.left() - 4.0, y),
                    Align2::RIGHT_CENTER,
                    label,
                    font.clone(),
                    axis,
                );
            }
            let lane_painter = painter.with_clip_rect(plot.expand(1.0));
            let line = |from: usize, to: usize, color: Color32| {
                let (from, to) = (from.max(first), to.min(last));
                if from <= to {
                    draw_series(
                        &lane_painter,
                        plot,
                        values,
                        env,
                        from,
                        to,
                        lo,
                        hi,
                        color,
                        &sx,
                        &sy,
                    );
                }
            };
            match &spans {
                None => line(first, last, LINE),
                Some(spans) => {
                    line(first, last, LINE_OUT);
                    for &(.., a, b) in spans {
                        line(a, b, LINE);
                    }
                }
            }
            for l in limits.iter().filter(|l| l.lane == k) {
                let y = l.y + lane.top() - slot_top(k); // the lane may be gliding
                painter.extend(egui::Shape::dashed_line(
                    &[Pos2::new(left, y), Pos2::new(right, y)],
                    Stroke::new(1.0_f32, TEXT_DEFAULT),
                    4.0,
                    3.0,
                ));
                let text = painter.layout_no_wrap(
                    l.label.clone(),
                    FontId::monospace(11.0),
                    TEXT_BUTTON_HOVER,
                );
                let chip = Align2::RIGHT_CENTER
                    .anchor_size(Pos2::new(right, y), text.size() + Vec2::new(10.0, 2.0));
                painter.rect(
                    chip,
                    0.0,
                    Color32::from_gray(38),
                    Stroke::new(1.0_f32, Color32::from_gray(85)),
                    egui::StrokeKind::Inside,
                );
                painter.galley(chip.min + Vec2::new(5.0, 1.0), text, TEXT_BUTTON_HOVER);
            }
            if playhead_in_view {
                painter.line_segment(
                    [
                        Pos2::new(cur_x, lane.top()),
                        Pos2::new(cur_x, lane.bottom()),
                    ],
                    (1.5, PLAYHEAD),
                );
            }
            let v = values[read_f];
            if v.is_finite() && hover.is_some() && !selecting && dragging.is_none() {
                painter.circle_filled(Pos2::new(sx(read_f as f64), sy(v)), 3.5, LINE);
            }
            // The pin at the top of the gutter; the head strip: the name at
            // the left, the readout at the right. The preview's lane is
            // outlined dashed.
            let head_y = lane.top() + LANE_HEAD / 2.0;
            let is_preview = preview == Some(k);
            let pin = pin_in(lane);
            let hot = dragging.is_none() && raw_hover.is_some_and(|p| pin.contains(p));
            if hot {
                painter.rect_filled(pin, 0.0, Color32::from_gray(58));
            }
            let ink = match (hot, is_preview) {
                (true, _) => TEXT_BUTTON_HOVER,
                (false, true) => PREVIEW_LINE,
                (false, false) => TEXT_DEFAULT,
            };
            paint_pin(&painter, pin.center(), !is_preview, ink);
            painter.text(
                Pos2::new(plot.left() + 2.0, head_y),
                Align2::LEFT_CENTER,
                names[k],
                FontId::proportional(11.0),
                TEXT_DEFAULT,
            );
            if is_preview {
                dashed_rect(&painter, lane.shrink(0.5), PREVIEW_LINE);
            }
            let text = format!(
                "#{read_f}  {}",
                match cats {
                    Some(c) if v.is_finite() => c[v as usize].clone(),
                    _ if v.is_finite() => crate::dai::fmt_float(v),
                    _ => "—".into(),
                }
            );
            painter.text(
                Pos2::new(plot.right(), head_y),
                Align2::RIGHT_CENTER,
                text,
                FontId::monospace(11.0),
                TEXT_DEFAULT,
            );
            if lifted {
                super::reorder::paint_held_outline(&painter, lane);
            }
        };

        // ---- The lanes, the dragged one last (over the others) with the slot
        // it will take marked under it ----
        let lifted = dragging.map(|(from, ..)| from);
        for k in (0..n).filter(|&k| Some(k) != lifted) {
            draw_lane(k, false);
        }
        if let Some((_, _, to)) = dragging {
            super::reorder::paint_open_slot(&painter, slot_rect(to).shrink(1.0));
        }
        if let (Some(a), true) = (self.dai_panel.select_from, selecting) {
            if let Some(b) = pointer_x {
                let (x0, x1) = (sx(a.min(b)), sx(a.max(b)));
                paint_band(&painter, x0.max(left)..=x1.min(right), all_y.clone());
            }
        }
        if let Some(k) = lifted {
            draw_lane(k, true);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        } else if raw_hover.is_some_and(|p| !selecting && pin_at(p).is_some()) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        } else if raw_hover.is_some_and(|p| !selecting && on_grip(p)) {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        } else if self.dai_panel.limit_drag.is_some()
            || (over_limit && !selecting && !resp.dragged())
        {
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        } else if hover.is_some() && !selecting {
            let x = sx(read_f as f64);
            painter.line_segment(
                [Pos2::new(x, *all_y.start()), Pos2::new(x, *all_y.end())],
                (1.0, Color32::from_gray(200)),
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        self.dai_panel.limits = limits;
        out
    }
}

/// What a graph draw asks of its caller.
#[derive(Default)]
pub(super) struct GraphOut {
    /// A frame clicked: jump there.
    pub(super) jump: Option<usize>,
    /// Lane `.0` dropped on lane `.1`: move its column there.
    pub(super) reorder: Option<(usize, usize)>,
    /// The pin of this lane clicked: pin or unpin its column.
    pub(super) pin: Option<usize>,
}

/// What the graph draws.
pub(super) struct Graph<'a> {
    /// The lanes' columns and series, top to bottom.
    pub(super) names: &'a [&'a str],
    pub(super) keys: &'a [SeriesKey],
    /// The previewed column's lane, the last.
    pub(super) preview: Option<usize>,
    /// The frames passing the filter.
    pub(super) pass: Option<&'a Pass>,
    /// The height the lanes share, the frames graphed and the playhead's.
    pub(super) avail: f32,
    pub(super) span: usize,
    pub(super) current: usize,
}

/// A lane's y range: its finite values padded by 5 %, a flat series opened
/// to ±0.5, and 0..1 when it has none.
pub(super) fn y_range(values: &[f64]) -> (f64, f64) {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for &v in values {
        if v.is_finite() {
            lo = lo.min(v);
            hi = hi.max(v);
        }
    }
    if !lo.is_finite() {
        (0.0, 1.0)
    } else if hi <= lo {
        (lo - 0.5, hi + 0.5)
    } else {
        let pad = (hi - lo) * 0.05;
        (lo - pad, hi + pad)
    }
}

/// One lane's series over frames `first..=last`: a polyline when sparse (with
/// dots when very sparse), a min/max envelope per pixel column when there are
/// more frames than pixels. A lone frame between lines is a dot.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_series(
    painter: &egui::Painter,
    plot: Rect,
    values: &[f64],
    env: Option<&EnvCache>,
    first: usize,
    last: usize,
    lo: f64,
    hi: f64,
    color: Color32,
    sx: &dyn Fn(f64) -> f32,
    sy: &dyn Fn(f64) -> f32,
) {
    let x_at = |px: f32| lo + (px - plot.left()) as f64 * (hi - lo) / plot.width() as f64;
    let n = last + 1 - first.min(last + 1);
    if n as f32 > plot.width() * 1.5 {
        let cols = plot.width().floor() as usize;
        let spans = (0..cols).map(|c| {
            let a = x_at(plot.left() + c as f32).ceil().max(first as f64) as usize;
            let b = (x_at(plot.left() + c as f32 + 1.0).ceil() as usize).min(last + 1);
            (a, b)
        });
        // One quad per column, in a single mesh. Not line segments: egui snaps
        // a segment's ends to the pixel grid, which collapsed the one-point
        // segment of a flat column to nothing at a fractional scale (125 %),
        // leaving holes in a horizontal line.
        let key = [
            first as u64,
            last as u64,
            lo.to_bits(),
            hi.to_bits(),
            plot.left().to_bits() as u64,
            plot.width().to_bits() as u64,
        ];
        let cached = env.and_then(|e| {
            let e = e.borrow();
            e.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone())
        });
        let columns = cached.unwrap_or_else(|| {
            let v = envelope(values, first, spans);
            if let Some(e) = env {
                let mut e = e.borrow_mut();
                if e.len() >= ENV_CACHED {
                    e.remove(0);
                }
                e.push((key, v.clone()));
            }
            v
        });
        let mut mesh = egui::Mesh::default();
        for (c, range) in columns.into_iter().enumerate() {
            if let Some((mn, mx)) = range {
                let x = plot.left() + c as f32;
                let rect = Rect::from_min_max(
                    Pos2::new(x, sy(mx) - 0.5),
                    Pos2::new(x + 1.0, sy(mn) + 0.5),
                );
                mesh.add_colored_rect(rect, color);
            }
        }
        painter.add(mesh);
    } else {
        let mut run: Vec<Pos2> = Vec::new();
        let flush = |run: &mut Vec<Pos2>| {
            if run.len() > 1 {
                painter.add(egui::Shape::line(std::mem::take(run), (1.5, color)));
            } else if let Some(p) = run.pop() {
                painter.circle_filled(p, 1.0, color);
            }
        };
        // By the whole view's frames: a part of it is drawn like the rest.
        let dots = ((hi - lo) as f32) < plot.width() / 6.0;
        for (f, &v) in values.iter().enumerate().take(last + 1).skip(first) {
            if v.is_finite() {
                let p = Pos2::new(sx(f as f64), sy(v));
                if dots {
                    painter.circle_filled(p, 2.5, color);
                }
                run.push(p);
            } else {
                flush(&mut run);
            }
        }
        flush(&mut run);
    }
}

/// The envelope's `(min, max)` per pixel column, each column covering frames
/// `a..b` of `spans`; `None` where a column has no finite value. A column also
/// reaches the frame just before it (from `first` on), when finite: drawn
/// alone, a column's bar and its neighbour's don't touch wherever the line is
/// steeper than a pixel per column, and the line showed gaps there.
pub(super) fn envelope(
    values: &[f64],
    first: usize,
    spans: impl Iterator<Item = (usize, usize)>,
) -> Vec<Option<(f64, f64)>> {
    spans
        .map(|(a, b)| {
            let (mut mn, mut mx) = (f64::INFINITY, f64::NEG_INFINITY);
            for &v in values.get(a..b).unwrap_or(&[]) {
                if v.is_finite() {
                    mn = mn.min(v);
                    mx = mx.max(v);
                }
            }
            if !mn.is_finite() {
                return None;
            }
            if let Some(&p) = a
                .checked_sub(1)
                .filter(|&p| p >= first)
                .and_then(|p| values.get(p))
            {
                if p.is_finite() {
                    mn = mn.min(p);
                    mx = mx.max(p);
                }
            }
            Some((mn, mx))
        })
        .collect()
}

/// Move column `from` to where `to` is in the selection: before it when
/// moving up, after it when moving down — the dropped lane takes the place
/// of the one it was dropped on.
pub(super) fn move_column(cols: &mut Vec<String>, from: &str, to: &str) {
    let (Some(a), Some(b)) = (
        cols.iter().position(|c| c == from),
        cols.iter().position(|c| c == to),
    ) else {
        return;
    };
    let item = cols.remove(a);
    cols.insert(b, item);
}

/// `text` cut to `width` points in `font`, ending in `…` when it was cut.
pub(super) fn elide(painter: &egui::Painter, text: &str, font: &FontId, width: f32) -> String {
    let w = |s: &str| {
        painter
            .layout_no_wrap(s.to_owned(), font.clone(), Color32::WHITE)
            .size()
            .x
    };
    if w(text) <= width {
        return text.to_owned();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let s: String = chars.iter().chain(['…'].iter()).collect();
        if w(&s) <= width {
            return s;
        }
    }
    "…".into()
}
