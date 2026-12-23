//! The frame bar: transport, loop window, fps and Step, the frame readout,
//! and the scrubber with its resident shading and loop brackets (§8).

use super::*;

impl CimApp {
    /// The bottom transport strip: play / step controls, the driven media's
    /// name and frame counter, and a full-width scrubber. Everything here reads
    /// and moves the **transport's** timeline (`transport`) — the shared one, or
    /// the focused pane's own when that pane is temporally unsynced (§8).
    pub(in crate::app) fn draw_frame_bar(&mut self, ui: &mut egui::Ui) {
        let len = self.transport_len();
        let at_end = self.transport_at_end();
        let cur = self.transport();

        ui.horizontal(|ui| {
            // --- transport group ---
            let play = if self.playback.playing {
                t!("frame_bar.pause")
            } else {
                t!("frame_bar.play")
            };
            if ui
                .button(play)
                .on_hover_text(self.hover_for(Action::PlayPause, &t!("frame_bar.play_hover")))
                .clicked()
            {
                self.playback.playing = !self.playback.playing;
            }
            // Step through `apply_action` so these obey the active loop window
            // exactly like the keyboard / Ctrl+wheel controls.
            if ui
                .button(t!("frame_bar.prev"))
                .on_hover_text(self.hover_for(Action::PrevFrame, &t!("action.prev_frame")))
                .clicked()
            {
                self.apply_action(Action::PrevFrame, ui.ctx());
            }
            if ui
                .button(t!("frame_bar.next"))
                .on_hover_text(self.hover_for(Action::NextFrame, &t!("action.next_frame")))
                .clicked()
            {
                self.apply_action(Action::NextFrame, ui.ctx());
            }
            ui.separator();

            // --- loop group: enable, reset-to-full, and start/end fields ---
            toggle(ui, &mut self.playback.loop_playback, t!("frame_bar.loop"))
                .on_hover_text(t!("frame_bar.loop_hover"));
            if ui
                .add_enabled(
                    self.playback.loop_range.is_some(),
                    egui::Button::new(t!("frame_bar.full")),
                )
                .on_hover_text(t!("frame_bar.full_hover"))
                .clicked()
            {
                self.playback.loop_range = None;
            }
            // 0-based start/end fields (typeable or draggable). Editing either
            // sets a sub-range; they mirror the timeline brackets.
            let (lo, hi) = self.loop_bounds(len);
            let last = len.saturating_sub(1);
            let (mut s, mut e) = (lo, hi);
            // The brackets are buttons: put that end on the current frame.
            let here = self.transport_frame().min(last);
            let bracket =
                |ui: &mut egui::Ui, text: &str, action: Action, desc: std::borrow::Cow<str>| {
                    let tip = self.hover_for(action, &desc);
                    ui.add(egui::Button::new(text).min_size(Vec2::new(18.0, 0.0)))
                        .on_hover_text(tip)
                        .clicked()
                };
            let start_here = bracket(
                ui,
                "[",
                Action::LoopStartHere,
                t!("frame_bar.loop_start_hover", n = here),
            );
            let s_resp = ui.add(egui::DragValue::new(&mut s).range(0..=hi).speed(0.25));
            ui.label("–");
            let e_resp = ui.add(egui::DragValue::new(&mut e).range(lo..=last).speed(0.25));
            let end_here = bracket(
                ui,
                "]",
                Action::LoopEndHere,
                t!("frame_bar.loop_end_hover", n = here),
            );
            if s_resp.changed() {
                self.set_loop_start(s.min(hi));
            }
            if e_resp.changed() {
                self.playback.loop_range = Some((lo, e.clamp(lo, last)));
            }
            if start_here {
                self.loop_here(true);
            }
            if end_here {
                self.loop_here(false);
            }
            // The DAI filter, once one is set: the window it is set in may be
            // closed while it still keeps frames out.
            if let Some(pane) = self.timeline_filter_pane() {
                // The count goes before the bar's two ends would meet.
                let roomy = ui.available_width() > 950.0;
                self.filter_toggle(ui, pane, roomy);
            }
            ui.separator();

            // --- rate / load group ---
            let recorded = self.recorded_clock().is_some();
            ui.add_enabled(
                !recorded,
                egui::Slider::new(&mut self.playback.fps, 1.0..=MAX_PLAY_FPS)
                    .suffix(" fps")
                    .fixed_decimals(0),
            );
            self.time_controls(ui);
            // Fast-forward stride: decode 1 of every N frames, skim the N-1 in
            // between by header only. Affects Load all, playback and the
            // next/previous steps. The toggle switches it on and off (off = every
            // frame) without losing the value; editing the value switches it on.
            let keys = |a| self.config.keybindings.chord_for(a).map(|c| c.name());
            let mut hover = t!("frame_bar.step_toggle_hover").into_owned();
            if let (Some(next), Some(prev)) = (keys(Action::NextStep), keys(Action::PrevStep)) {
                hover += "\n";
                hover += &t!("frame_bar.step_keys_hover", next = next, prev = prev);
            }
            toggle(ui, &mut self.playback.step_on, t!("frame_bar.step")).on_hover_text(hover);
            let mut ff = self.playback.fast_forward.max(1);
            if ui
                .add(
                    egui::DragValue::new(&mut ff)
                        .range(1..=1_000_000)
                        .speed(0.1),
                )
                .on_hover_text(t!("frame_bar.step_hover"))
                .changed()
            {
                self.playback.fast_forward = ff.max(1);
                self.playback.step_on = true;
                // Kept for the next run.
                self.config.step = self.playback.fast_forward;
            }
            if toggle(ui, &mut self.playback.reverse, t!("frame_bar.reverse"))
                .on_hover_text(t!("frame_bar.reverse_hover"))
                .changed()
            {
                self.playback.prefetch = None; // a step under way went the other way
            }
            // While a bulk load runs, offer Stop; otherwise Load all / Load offsets.
            if self.decoding_all {
                if ui
                    .button(t!("frame_bar.stop"))
                    .on_hover_text(t!("frame_bar.stop_load_hover"))
                    .clicked()
                {
                    self.stop_load();
                }
            } else {
                if ui
                    .button(t!("frame_bar.load_all"))
                    .on_hover_text(self.hover_for(Action::LoadAll, &t!("frame_bar.load_all_hover")))
                    .clicked()
                {
                    self.load_all();
                }
                // A single offset-discovery button. Fast offset discovery
                // availability for the timeline-driving media (cached per pane; a
                // few header reads, re-measured on reload) picks both the label
                // and the action: when it's available the button reads "Load
                // offsets (fast)" and runs the instant binary-search path;
                // otherwise it reads "Load offset" and rides the ordinary
                // header-probe discovery (its reason rides the hover).
                let fast_avail = self
                    .panes
                    .get_mut(cur)
                    .map(|p| {
                        p.fast_jump
                            .get_or_insert_with(|| media::fast_jump_availability(&p.media))
                            .clone()
                    })
                    .unwrap_or_else(|| Err(String::new()));

                let reason = fast_avail.as_ref().err().map_or("", String::as_str);
                let offsets_hover = if reason.is_empty() {
                    t!("frame_bar.load_offsets_hover").into_owned()
                } else {
                    format!(
                        "{}\n\n{}",
                        t!("frame_bar.load_offsets_hover"),
                        t!("frame_bar.load_offsets_slow", reason = reason)
                    )
                };
                if ui
                    .button(t!("frame_bar.load_offsets"))
                    .on_hover_text(offsets_hover)
                    .clicked()
                {
                    self.load_offsets();
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                // 0-based: current index over the last discovered index.
                let last = len.saturating_sub(1);
                let count = if at_end {
                    format!("{last}")
                } else {
                    format!("{last}+")
                };
                ui.monospace(format!("/ {count}"));
                // Typeable current index: jump straight to any frame. A target
                // past the discovered end rides the frontier (spinner, no
                // intermediate frames drawn) via `pending_seek`/`drive_seek`.
                // The buffer shows the live frame while not editing — or, while a
                // seek catches up, the frame it is heading to, so queued steps
                // count up as they're pressed.
                let shown = util::frame_label(self.step_origin());
                let (_, typed) = util::commit_field(
                    ui,
                    &mut self.frame_edit,
                    egui::Id::unique("frame_bar_frame"),
                    || shown,
                    |f| {
                        f.desired_width(52.0)
                            .align(egui::Align2::RIGHT_CENTER)
                            .font(egui::TextStyle::Monospace)
                    },
                );
                // Try a fast jump first (instant on a regular layout); it falls
                // back to riding the frontier when that isn't possible.
                if let Some(target) = typed.as_deref().and_then(util::parse_frame) {
                    self.do_fast_jump(target);
                }
                ui.monospace(t!("frame_bar.frame"));
                // What actually reaches the screen, next to the fps asked for on
                // the left — they part when decoding or rendering can't keep up.
                let now = ui.input(|i| i.time);
                let hz = self.playback.shown.hz(now);
                // The monitor's refresh, when known: the ceiling on what can show.
                let display = ui.input(|i| i.viewport().monitor_refresh_rate);
                let hover = match display {
                    Some(d) => format!(
                        "{}\n{}",
                        t!("frame_bar.shown_hz_hover"),
                        t!("frame_bar.display_hz", hz = format!("{d:.0}"))
                    ),
                    None => t!("frame_bar.shown_hz_hover").into_owned(),
                };
                ui.monospace(t!("frame_bar.shown_hz", hz = format!("{hz:.0}")))
                    .on_hover_text(hover);
                if hz > 0.0 {
                    // Nothing else repaints once playback stops; let it fall to 0.
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
                }
                // Where in the filtered frames this one is, given the room.
                let roomy = ui.available_width() > 170.0;
                if let Some(pass) = self.timeline_pass().filter(|_| roomy) {
                    let f = self.transport_frame();
                    ui.weak(if pass.contains(f) {
                        t!(
                            "frame_bar.filter_place",
                            k = pass.before(f) + 1,
                            n = pass.frames.len()
                        )
                    } else {
                        t!("frame_bar.filter_out")
                    });
                }
                // While a typed seek is riding the frontier (target past the
                // discovered end), offer a Stop to abandon the look-ahead so the
                // timeline stays where it is instead of chasing the frontier.
                if self.pending_seek.is_some()
                    && ui
                        .button(t!("frame_bar.stop"))
                        .on_hover_text(t!("frame_bar.stop_seek_hover"))
                        .clicked()
                {
                    self.pending_seek = None;
                }
            });
        });

        ui.add_space(3.0);

        self.draw_scrubber(ui, len, at_end);
    }

    /// A wide, click/drag-seekable frame track filling the panel width. Frames
    /// resident in memory are drawn in the accent colour (the rest greyed);
    /// draggable brackets mark the loop window (dimmed outside); a playhead
    /// marks the current frame, and per-frame ticks appear when short enough.
    pub(in crate::app) fn draw_scrubber(&mut self, ui: &mut egui::Ui, len: usize, at_end: bool) {
        let width = ui.available_width();
        let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let span = (len.saturating_sub(1)).max(1) as f32;
        let x_of = |k: usize| rect.left() + rect.width() * (k as f32 / span);
        let (lo, hi) = self.loop_bounds(len);
        let (xlo, xhi) = (x_of(lo), x_of(hi));

        // Base track = "not loaded".
        painter.rect_filled(rect, 0.0, Color32::from_gray(50));

        // Frames resident in memory, in the accent colour, one rect per run of
        // contiguous frames — and runs closer than a pixel share a rect, so a
        // strided load (every `ff`-th frame) doesn't paint one per frame.
        let runs = self
            .panes
            .get(self.transport())
            .map(|p| p.media.resident_runs())
            .unwrap_or_else(|| std::sync::Arc::new([]));
        let cell = rect.width() / span; // px per frame
        let mut spans: Vec<(f32, f32)> = Vec::new();
        for &(a, b) in runs.iter() {
            let xa = (x_of(a) - cell / 2.0).max(rect.left());
            let xb = (x_of(b) + cell / 2.0).min(rect.right());
            match spans.last_mut() {
                Some(last) if xa <= last.1 + 1.0 => last.1 = xb,
                _ => spans.push((xa, xb)),
            }
        }
        for (xa, xb) in spans {
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(xa, rect.top()), Pos2::new(xb, rect.bottom())),
                0.0,
                ACCENT,
            );
        }

        // Dim outside the loop window.
        let dim = Color32::from_black_alpha(120);
        if xlo > rect.left() {
            painter.rect_filled(
                Rect::from_min_max(rect.left_top(), Pos2::new(xlo, rect.bottom())),
                0.0,
                dim,
            );
        }
        if xhi < rect.right() {
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(xhi, rect.top()), rect.right_bottom()),
                0.0,
                dim,
            );
        }

        // Dim, the same way, the frames the DAI filter keeps out of the window.
        if let Some(pass) = self.timeline_pass() {
            let x_at = |f: f64| {
                let x = rect.left() + rect.width() * (f / span as f64) as f32;
                x.clamp(xlo, xhi)
            };
            let view = (lo as f64 - 0.5, hi as f64 + 0.5);
            let mut from = xlo;
            let end = (xhi, xhi, 0, 0);
            for (x0, x1, ..) in pass.spans(view, x_at).into_iter().chain([end]) {
                if x0 > from {
                    let r = Rect::from_x_y_ranges(from..=x0, rect.y_range());
                    painter.rect_filled(r, 0.0, dim);
                }
                from = x1;
            }
        }

        // Per-frame ticks while they stay legible; a "+" marker at the frontier.
        if len <= 80 {
            for k in 0..len {
                let x = x_of(k);
                painter.line_segment(
                    [
                        Pos2::new(x, rect.bottom() - 5.0),
                        Pos2::new(x, rect.bottom()),
                    ],
                    Stroke::new(1.0_f32, Color32::from_gray(90)),
                );
            }
        }
        if !at_end {
            painter.text(
                rect.right_center() - Vec2::new(6.0, 0.0),
                Align2::RIGHT_CENTER,
                "+",
                FontId::proportional(16.0),
                Color32::from_gray(150),
            );
        }

        // Loop brackets: [ at the start, ] at the end.
        let amber = Color32::from_rgb(240, 200, 80);
        let st = Stroke::new(2.0_f32, amber);
        let (top, bot, cap) = (rect.top(), rect.bottom(), 5.0);
        painter.line_segment([Pos2::new(xlo, top), Pos2::new(xlo, bot)], st);
        painter.line_segment([Pos2::new(xlo, top), Pos2::new(xlo + cap, top)], st);
        painter.line_segment([Pos2::new(xlo, bot), Pos2::new(xlo + cap, bot)], st);
        painter.line_segment([Pos2::new(xhi, top), Pos2::new(xhi, bot)], st);
        painter.line_segment([Pos2::new(xhi, top), Pos2::new(xhi - cap, top)], st);
        painter.line_segment([Pos2::new(xhi, bot), Pos2::new(xhi - cap, bot)], st);

        // Playhead.
        let px = x_of(self.transport_frame().min(len.saturating_sub(1)));
        painter.line_segment(
            [Pos2::new(px, rect.top()), Pos2::new(px, rect.bottom())],
            Stroke::new(2.0_f32, Color32::from_gray(235)),
        );
        painter.circle_filled(Pos2::new(px, rect.center().y), 6.0, Color32::from_gray(240));

        // Record what the cursor is over for the hover preview (`app::preview`).
        // Only recorded here — the fetching/rendering decisions run next update
        // from `tick`, and the box itself is drawn in a foreground layer after
        // this bar, so neither can be clipped to it or hitch this paint.
        //
        // The track is only 26 px tall, so a cursor sweeping *along* it drifts off
        // the edge constantly — and `hover_pos` also goes `None` for a frame
        // whenever something else briefly owns the hover. Either dropped the
        // preview mid-sweep. Accept the pointer anywhere within a few pixels of
        // the track as well, as long as it is still this layer's (nothing else is
        // over it), which keeps the box up across both.
        let hover = resp.hover_pos().or_else(|| {
            let p = ui.ctx().pointer_latest_pos()?;
            let near = rect.expand2(Vec2::new(0.0, PREVIEW_SLACK));
            (near.contains(p) && ui.ctx().layer_id_at(p) == Some(ui.layer_id())).then_some(p)
        });
        if let Some(p) = hover {
            let t = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let k = ((t * span).round() as usize).min(len.saturating_sub(1));
            self.preview.hover = Some((k, Pos2::new(p.x, rect.top())));
        }

        // Interaction: a drag that starts on a bracket moves it (sets the loop
        // range); otherwise a click/drag seeks.
        if len <= 1 {
            return;
        }
        // A generous grab zone on either side of each bracket so they're easy
        // to catch; when both are in reach, the nearer one wins.
        let grab = 18.0;
        let frame_at = |p: Pos2| -> usize {
            let t = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            (t * span).round() as usize
        };
        if resp.drag_started() {
            self.playback.loop_drag = resp.interact_pointer_pos().and_then(|p| {
                let (dlo, dhi) = ((p.x - xlo).abs(), (p.x - xhi).abs());
                if dlo <= grab || dhi <= grab {
                    Some(dlo <= dhi) // true = start bracket (the nearer one)
                } else {
                    None
                }
            });
        }
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let f = frame_at(p);
                match self.playback.loop_drag {
                    Some(true) => self.set_loop_start(f.min(hi)),
                    Some(false) => self.playback.loop_range = Some((lo, f.max(lo).min(len - 1))),
                    None => {
                        self.pending_seek = None;
                        self.playback.prefetch = None;
                        self.set_transport_frame(f);
                    }
                }
            }
        }
        if resp.drag_stopped() {
            self.playback.loop_drag = None;
        }
        if resp.clicked() {
            if let Some(p) = resp.interact_pointer_pos() {
                self.pending_seek = None;
                self.playback.prefetch = None;
                let f = frame_at(p);
                self.set_transport_frame(f);
            }
        }
    }

    // ---- view command ----------------------------------------------------
}
