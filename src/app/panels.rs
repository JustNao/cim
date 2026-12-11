//! The toolbar and the floating tool windows: media manager, and settings
//! (layout + keybindings).

use super::*;

/// The keyboard-shortcuts panel's content width.
pub(super) const SHORTCUTS_W: f32 = 380.0;
/// The library folder field's width in Settings.
const LIB_DIR_W: f32 = 240.0;
/// The Settings window's id.
pub(super) const SETTINGS_WINDOW: &str = "settings_window";

impl CimApp {
    pub(super) fn draw_toolbar(&mut self, ui: &mut egui::Ui) {
        ui.horizontal_wrapped(|ui| {
            if ui
                .button(t!("toolbar.open"))
                .on_hover_text(self.hover_for(Action::OpenFiles, ""))
                .clicked()
            {
                self.open_dialog(ui.ctx());
            }
            ui.separator();
            for (mode, label, action) in [
                (Mode::Grid, t!("toolbar.grid"), Action::ViewGrid),
                (Mode::Single, t!("toolbar.single"), Action::ViewSingle),
                (Mode::Ab, t!("toolbar.ab"), Action::ViewAb),
            ] {
                if ui
                    .selectable_label(self.mode == mode, label)
                    .on_hover_text(self.hover_for(action, ""))
                    .clicked()
                {
                    self.mode = mode;
                }
            }
            ui.separator();
            if ui
                .button(t!("toolbar.fit"))
                .on_hover_text(self.hover_for(Action::ResetView, ""))
                .clicked()
            {
                self.apply_action_local(Action::ResetView);
            }
            if ui
                .button("x1")
                .on_hover_text(self.hover_for(Action::ActualSize, ""))
                .clicked()
                && !self.panes.is_empty()
            {
                let size = self.panes[self.current].media.size();
                self.view_mut(self.current).actual_size(size);
            }
            // The zoom as a factor (`x4`, `x1/2`), typeable: a click selects it
            // all so a level can be typed straight over, committed on Enter /
            // focus loss about the view centre. Mirrors the live zoom otherwise.
            let field = egui::TextEdit::singleline(&mut self.zoom_edit)
                .id(egui::Id::unique("toolbar_zoom"))
                .desired_width(48.0)
                .align(egui::Align2::CENTER_CENTER);
            let mut out = field.show(ui);
            let resp = out
                .response
                .response
                .clone()
                .on_hover_text(t!("toolbar.zoom_hover"));
            if resp.gained_focus() {
                let end = self.zoom_edit.chars().count();
                out.state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::two(
                        egui::text::CCursor::new(0),
                        egui::text::CCursor::new(end),
                    )));
                out.state.store(ui.ctx(), resp.id);
            }
            let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
            if resp.lost_focus() && !escaped {
                if let Some(z) = crate::view::parse_zoom(&self.zoom_edit) {
                    if !self.panes.is_empty() {
                        let v = self.view_mut(self.current.min(self.panes.len() - 1));
                        v.zoom = z;
                        v.needs_fit = false;
                    }
                }
            }
            if !resp.has_focus() {
                self.zoom_edit = crate::view::fmt_zoom(self.view_zoom_label());
            }
            // Playback (Play/speed/Load all) and the scrubber live in the
            // full-width bottom frame bar, shown when the media is a sequence.

            ui.separator();
            ui.label(t!("toolbar.cols"));
            ui.add(egui::Slider::new(&mut self.config.max_columns, 1..=8))
                .on_hover_text(t!("toolbar.cols_hover"));
            ui.separator();
            if ui
                .selectable_label(self.show_manager, t!("toolbar.media"))
                .on_hover_text(self.hover_for(Action::ToggleManager, ""))
                .clicked()
            {
                self.show_manager = !self.show_manager;
            }
            if ui
                .selectable_label(self.show_settings, t!("toolbar.settings"))
                .on_hover_text(
                    self.hover_for(Action::ToggleSettings, &t!("toolbar.settings_hover")),
                )
                .clicked()
            {
                self.show_settings = !self.show_settings;
            }
            if ui
                .selectable_label(self.show_help, t!("toolbar.help"))
                .on_hover_text(t!("toolbar.help_hover"))
                .clicked()
            {
                self.show_help = !self.show_help;
                // Read the document on the first open, so a Help button that's
                // never pressed costs no file I/O.
                if self.show_help && self.help_doc.is_none() {
                    self.help_doc = Some(super::help::load());
                }
            }
            // Pipeline profiler — only offered when launched with CIM_DEBUG=1.
            if crate::debug::enabled()
                && ui
                    .selectable_label(self.show_debug, t!("toolbar.debug"))
                    .on_hover_text(t!("toolbar.debug_hover"))
                    .clicked()
            {
                self.show_debug = !self.show_debug;
            }

            // Transient notifications (e.g. "Settings saved") sit on the far
            // right of this same row, at normal size; they auto-clear after
            // `STATUS_TTL` (see `update`). A DAI still loading shows beside them
            // for as long as it takes (`dai_loading_note`).
            let dai = self.dai_loading_note(ui.ctx());
            if !self.status.is_empty() || dai.is_some() {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(note) = dai {
                        ui.add(egui::Spinner::new());
                        ui.label(note);
                    }
                    if !self.status.is_empty() {
                        ui.label(self.status.text());
                    }
                });
            }
        });

        // A/B operand pickers.
        if self.mode == Mode::Ab && !self.panes.is_empty() {
            ui.horizontal(|ui| {
                self.ab_picker(ui, true);
                ui.separator();
                self.ab_picker(ui, false);
            });
        }
    }

    pub(super) fn ab_picker(&mut self, ui: &mut egui::Ui, is_a: bool) {
        let n = self.panes.len();
        let cur = (if is_a { self.slot_a } else { self.slot_b }).min(n - 1);
        ui.label(if is_a { "A:" } else { "B:" });
        // A dropdown listing every open media (1-based index · name).
        let cur_text = format!("{}·{}", cur + 1, self.pane_name(cur));
        let mut chosen = cur;
        egui::ComboBox::from_id_salt(if is_a { "ab_pick_a" } else { "ab_pick_b" })
            .selected_text(cur_text)
            .show_ui(ui, |ui| {
                for i in 0..n {
                    let label = format!("{}·{}", i + 1, self.pane_name(i));
                    ui.selectable_value(&mut chosen, i, label);
                }
            });
        if is_a {
            self.slot_a = chosen;
        } else {
            self.slot_b = chosen;
        }
    }

    // ---- full-width frame bar -------------------------------------------

    /// The bottom transport strip: play / step controls, the driven media's
    /// name and frame counter, and a full-width scrubber. Everything here reads
    /// and moves the **transport's** timeline (`transport`) — the shared one, or
    /// the focused pane's own when that pane is temporally unsynced (§8).
    pub(super) fn draw_frame_bar(&mut self, ui: &mut egui::Ui) {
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
            ui.add(
                egui::Slider::new(&mut self.playback.fps, 1.0..=MAX_PLAY_FPS)
                    .suffix(" fps")
                    .fixed_decimals(0),
            );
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
                let field = egui::TextEdit::singleline(&mut self.frame_edit)
                    .desired_width(52.0)
                    .align(egui::Align2::RIGHT_CENTER)
                    .font(egui::TextStyle::Monospace);
                let resp = ui.add(field);
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    // Commit the typed target on Enter (focus is already lost here,
                    // so this must be checked before the not-focused sync below).
                    // Try a fast jump first (instant on a regular layout); it
                    // falls back to riding the frontier when that isn't possible.
                    if let Some(target) = util::parse_frame(&self.frame_edit) {
                        self.do_fast_jump(target);
                    }
                    self.frame_edit = util::frame_label(self.step_origin());
                } else if !resp.has_focus() {
                    // Keep the buffer showing the live frame while not editing —
                    // or, while a seek catches up, the frame it is heading to,
                    // so queued steps count up as they're pressed.
                    self.frame_edit = util::frame_label(self.step_origin());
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
    pub(super) fn draw_scrubber(&mut self, ui: &mut egui::Ui, len: usize, at_end: bool) {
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

    /// The "View command" window: shows the `cim …` line that reopens the
    /// current files at this exact view, with a button to copy it.
    pub(super) fn draw_viewcmd(&mut self, ctx: &egui::Context) {
        let mut open = self.show_viewcmd;
        self.drive_viewcmd_offsets();
        let cmd = self.view_command();
        let mut dock = self.dock(ctx, PanelKind::ViewCmd, t!("viewcmd.title"));
        egui::Window::new(t!("viewcmd.title"))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 560.0))
            .resizable(true)
            .default_width(560.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                ui.label(t!("viewcmd.intro"));
                ui.add_space(4.0);
                let len = cmd.chars().count();
                if len > VIEWCMD_SHOW_MAX {
                    // Too long to read (and to type into some shells): say so
                    // rather than fill the window; the button still copies it.
                    ui.colored_label(
                        Color32::from_rgb(240, 180, 90),
                        t!("viewcmd.too_long", len = len, max = VIEWCMD_SHOW_MAX),
                    );
                } else {
                    let mut text = cmd.clone();
                    ui.add(
                        egui::TextEdit::multiline(&mut text)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3)
                            .font(egui::TextStyle::Monospace),
                    );
                }
                if self.viewcmd_offered() {
                    ui.add_space(4.0);
                    self.draw_viewcmd_start(ui);
                }
                ui.add_space(6.0);
                if ui
                    .button(t!("viewcmd.copy"))
                    .on_hover_text(t!("viewcmd.copy_hover"))
                    .clicked()
                {
                    self.copy_view_command(ui.ctx());
                }
            });
        self.apply_dock(dock);
        if !open {
            // The rewrites are for this window's command: closing it leaves
            // the shortcut copying the plain one again.
            self.viewcmd = ViewCmdOpts::default();
            self.work.page_offsets.cancel_where(|_| true);
        }
        self.show_viewcmd = open;
    }

    /// Whether the window offers *Start at 0* / *Add offsets*: the command
    /// would start past frame 0.
    fn viewcmd_offered(&self) -> bool {
        self.timeline_len() > 1 && self.shared_frame != 0
    }

    /// The *Start at 0* and *Add offsets* toggles, plus what the offsets are
    /// waiting on or why one couldn't be found.
    fn draw_viewcmd_start(&mut self, ui: &mut egui::Ui) {
        let capable = (0..self.panes.len()).any(|i| self.offset_capable(i));
        let before = (self.viewcmd.from_zero, self.viewcmd.offsets);
        ui.horizontal(|ui| {
            toggle(ui, &mut self.viewcmd.from_zero, t!("viewcmd.from_zero"))
                .on_hover_text(t!("viewcmd.from_zero_hover"));
            ui.add_enabled_ui(capable, |ui| {
                toggle(ui, &mut self.viewcmd.offsets, t!("viewcmd.offsets"))
                    .on_hover_text(t!("viewcmd.offsets_hover"))
                    .on_disabled_hover_text(t!("viewcmd.offsets_none"));
            });
        });
        if (self.viewcmd.from_zero, self.viewcmd.offsets) != before {
            // The command shown this pass was built before the click.
            ui.ctx().request_repaint();
        }
        if !self.viewcmd.offsets {
            return;
        }
        let mut pending = false;
        for (i, p) in self.panes.iter().enumerate() {
            match self.viewcmd.found.get(&p.id) {
                Some((_, None)) => pending = true,
                Some((_, Some(Err(e)))) => {
                    ui.colored_label(
                        Color32::from_rgb(240, 180, 90),
                        t!("viewcmd.offsets_failed", name = self.pane_name(i), err = e),
                    );
                }
                _ => {}
            }
        }
        if pending {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(t!("viewcmd.offsets_pending"));
            });
        }
    }

    /// Whether pane `i` can be written as an offset token: one multi-page TIFF.
    fn offset_capable(&self, i: usize) -> bool {
        let p = &self.panes[i];
        matches!(p.source, Source::File(..)) && matches!(p.media, media::Media::TiffSeq(_))
    }

    /// The page of pane `i` whose IFD offset *Add offsets* needs: the one it
    /// shows. `None` when the pane can't be pinned — not a multi-page TIFF, or
    /// read from an origin of its own while the command keeps its frame (one
    /// token can't carry both an origin and a known page).
    fn offset_ask(&self, i: usize) -> Option<OffsetAsk> {
        let Source::File(path, entry) = &self.panes[i].source else {
            return None;
        };
        if !self.offset_capable(i) || (entry.origin.is_some() && !self.viewcmd.from_zero) {
            return None;
        }
        Some(OffsetAsk {
            path: path.clone(),
            origin: entry.origin,
            page: self.frame_disp(i),
        })
    }

    /// Land the offsets found and ask for the ones the panes now need. The
    /// walk is file I/O (one header read per page before the shown one), so it
    /// runs on `Workers::page_offsets`; the command pins a pane once it lands.
    pub(super) fn drive_viewcmd_offsets(&mut self) {
        for (id, res) in self.work.page_offsets.drain() {
            if let Some((_, slot)) = self.viewcmd.found.get_mut(&id) {
                *slot = Some(res);
            }
        }
        if !self.viewcmd.offsets || !self.viewcmd_offered() {
            return;
        }
        for i in 0..self.panes.len() {
            let Some(ask) = self.offset_ask(i) else {
                continue;
            };
            let id = self.panes[i].id;
            if self.viewcmd.found.get(&id).is_some_and(|(a, _)| *a == ask) {
                continue;
            }
            // A pane opened at a known page already has its offset.
            let known = match &self.panes[i].source {
                Source::File(_, e) => e.known.filter(|&(page, _)| page == ask.page),
                _ => None,
            };
            match known {
                Some((_, offset)) => {
                    self.work.page_offsets.cancel(id);
                    self.viewcmd.found.insert(id, (ask, Some(Ok(offset))));
                }
                None => {
                    self.work.page_offsets.request(id, ask.clone());
                    self.viewcmd.found.insert(id, (ask, None));
                }
            }
        }
    }

    /// Where the command starts, from the window's toggles: the plain command
    /// unless the window is open and offers them.
    pub(super) fn viewcmd_start(&self) -> CmdStart {
        if !self.show_viewcmd || !self.viewcmd_offered() {
            return CmdStart::default();
        }
        let v = &self.viewcmd;
        let pinned = match v.offsets {
            true => (0..self.panes.len())
                .filter_map(|i| {
                    let ask = self.offset_ask(i)?;
                    let id = self.panes[i].id;
                    match v.found.get(&id)? {
                        (a, Some(Ok(offset))) if *a == ask => Some((id, (ask.page, *offset))),
                        _ => None,
                    }
                })
                .collect(),
            false => HashMap::new(),
        };
        CmdStart {
            from_zero: v.from_zero,
            pinned,
        }
    }

    /// The `CIM_DEBUG` profiler window: one row per pipeline stage (read →
    /// display) with last / average / min / max times over the recent window, so
    /// the slowest stage stands out. Only reachable when `crate::debug::enabled()`.
    pub(super) fn draw_debug(&mut self, ctx: &egui::Context) {
        use crate::debug::Stage;
        let mut open = self.show_debug;
        let mut dock = self.dock(ctx, PanelKind::Debug, t!("debug.title"));
        egui::Window::new(t!("debug.title"))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 440.0))
            .resizable(true)
            .default_width(440.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                // Its figures are copied out to be reported.
                ui.style_mut().interaction.selectable_labels = true;
                ui.horizontal(|ui| {
                    ui.label(t!("debug.intro"));
                    if ui
                        .button(t!("debug.reset"))
                        .on_hover_text(t!("debug.reset_hover"))
                        .clicked()
                    {
                        self.metrics = Default::default();
                        self.steps_committed = 0;
                        self.steps_waited = 0;
                    }
                });
                ui.add_space(6.0);

                // Plain ASCII only in this window: its text is copied out to be
                // reported, and a VNC clipboard mangles anything past Latin-1.
                let ms =
                    |v: Option<f64>| v.map(|v| format!("{v:.2}")).unwrap_or_else(|| "-".into());
                let row = |ui: &mut egui::Ui, name: std::borrow::Cow<'_, str>, s: &Stage| {
                    ui.label(name);
                    ui.monospace(ms(s.last()));
                    ui.monospace(ms(s.avg()));
                    ui.monospace(ms(s.std()));
                    ui.monospace(ms(s.min()));
                    ui.monospace(ms(s.max()));
                    ui.monospace(format!("{}", s.count()));
                    ui.end_row();
                };

                egui::Grid::new("debug_timings")
                    .num_columns(7)
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(t!("debug.col_stage"));
                        ui.strong(t!("debug.col_last"));
                        ui.strong(t!("debug.col_avg"));
                        ui.strong(t!("debug.col_std"));
                        ui.strong(t!("debug.col_min"));
                        ui.strong(t!("debug.col_max"));
                        ui.strong(t!("debug.col_n"));
                        ui.end_row();

                        let m = &self.metrics;
                        row(ui, t!("debug.stage_read"), &m.read);
                        row(ui, t!("debug.stage_decode"), &m.decode);
                        row(ui, t!("debug.stage_render"), &m.lut);
                        row(ui, t!("debug.stage_operators"), &m.operators);
                        row(ui, t!("debug.stage_expand"), &m.expand);
                        row(ui, t!("debug.stage_upload"), &m.upload);
                        row(ui, t!("debug.stage_paint"), &m.paint);
                        row(ui, t!("debug.stage_paint_upload"), &m.paint_upload);
                        row(ui, t!("debug.stage_paint_idle"), &m.paint_idle);
                        row(ui, t!("debug.stage_update"), &m.frame);
                    });

                // The texture data behind the paint row, and how much of it the
                // ahead queue is holding back (`drain_uploads`).
                ui.add_space(6.0);
                let mib =
                    |v: Option<f64>| v.map(|v| format!("{v:.1}")).unwrap_or_else(|| "-".into());
                ui.label(t!(
                    "debug.uploaded",
                    last = mib(self.metrics.uploaded.last()),
                    avg = mib(self.metrics.uploaded.avg()),
                    max = mib(self.metrics.uploaded.max()),
                    queued = self.work.uploads.len()
                ));
                // Playback: how often a step found its frame not ready when it
                // was due, and how far ahead each shown pane has rendered —
                // together they say whether rendering keeps up (an empty
                // queue) or the display is the limit (a full one).
                ui.add_space(6.0);
                ui.label(t!(
                    "debug.steps_waited",
                    waited = self.steps_waited,
                    steps = self.steps_committed
                ));
                let ahead: Vec<String> = self
                    .displayed_indices()
                    .into_iter()
                    // Rendered, whether uploaded yet or still in the queue.
                    .map(|i| {
                        let queued = self.work.queued_bases(self.panes[i].id);
                        (self.panes[i].tex.ready_ahead() + queued).to_string()
                    })
                    .collect();
                ui.label(t!(
                    "debug.ahead",
                    depth = self.render_ahead_depth(),
                    panes = ahead.join(", ")
                ));
                // Adaptive rendering: how much texture memory the cached
                // viewport regions hold (the pan-back cache).
                if self.config.adaptive_render {
                    ui.add_space(6.0);
                    ui.label(t!(
                        "debug.regions",
                        mb = self.work.regions.resident_bytes() >> 20
                    ));
                }
            });
        self.apply_dock(dock);
        self.show_debug = open;
    }

    pub(super) fn view_zoom_label(&self) -> f32 {
        if self.panes.is_empty() {
            1.0
        } else {
            self.view_ref(self.current.min(self.panes.len() - 1)).zoom
        }
    }

    pub(super) fn apply_action_local(&mut self, action: Action) {
        if action == Action::ResetView {
            self.shared_view.request_fit();
            for p in &mut self.panes {
                p.transform.request_fit();
            }
        }
    }

    pub(super) fn draw_manager(&mut self, ctx: &egui::Context) {
        let mut open = self.show_manager;
        let shared_view = self.shared_view;
        let shared_frame = self.shared_frame;
        let shared_visual = self.shared_visual;
        let shared_rotation = self.shared_rotation;
        let shared_flip = self.shared_flip;

        // Row drag-to-reorder (live, see `util::shift_shapes`): rows collects
        // each media row's top and the shapes it painted, so the rows can be
        // shown where the drop would put them; do_move carries the resolved
        // (from, to) out to be applied after the window closes.
        let mut rows: Vec<Row> = Vec::new();
        let mut rows_bottom = 0.0;
        let mut do_move: Option<(usize, usize)> = None;

        let mut dock = self.dock(ctx, PanelKind::Manager, t!("manager.title"));
        egui::Window::new(t!("manager.title"))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 560.0))
            // Width stays user-resizable, but let the height auto-size so the
            // window grows to include every media row (the inner ScrollArea only
            // kicks in once the list is taller than the screen).
            .resizable([true, false])
            .default_width(560.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                if self.panes.is_empty() {
                    ui.label(t!("manager.empty"));
                    return;
                }

                // Cap at ~the screen height so an auto-sizing window doesn't grow
                // off-screen; below that the ScrollArea shrinks to content so every
                // row shows without scrolling.
                let max_h = ctx.content_rect().height() * 0.85;
                // A solid (not floating) bar: once the list overflows it takes
                // its own strip instead of covering the rows' close "✖" column.
                ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                egui::ScrollArea::vertical()
                    .max_height(max_h)
                    .show(ui, |ui| {
                        egui::Grid::new("media_table")
                            .num_columns(8)
                            .striped(true)
                            .spacing([10.0, 6.0])
                            .show(ui, |ui| {
                                ui.label(t!("manager.col_show"));
                                ui.label("#");
                                ui.label(t!("manager.col_name"));
                                ui.label(t!("manager.col_frames"));
                                ui.label(t!("manager.col_single"));
                                ui.label(t!("manager.col_ab"));
                                ui.label(t!("manager.col_sync"))
                                    .on_hover_text(t!("manager.col_sync_hover"));
                                ui.label("");
                                ui.end_row();

                                // Aggregate row: each toggle here drives the matching
                                // column for every media below it. Single / A / B are
                                // single-target selectors, so they get no aggregate.
                                {
                                    let mut all_vis = self.panes.iter().all(|p| p.visible);
                                    if ui
                                        .checkbox(&mut all_vis, "")
                                        .on_hover_text(t!("manager.show_all_hover"))
                                        .changed()
                                    {
                                        for p in &mut self.panes {
                                            p.visible = all_vis;
                                        }
                                    }
                                    ui.label("");
                                    ui.strong(t!("manager.all"));
                                    ui.label("");
                                    ui.label(""); // Single
                                    ui.label(""); // A / B
                                    ui.horizontal(|ui| {
                                        let mut all_pos = self.panes.iter().all(|p| p.sync_spatial);
                                        if ui
                                            .checkbox(&mut all_pos, t!("manager.sync_pos"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if !all_pos && p.sync_spatial {
                                                    p.transform = shared_view;
                                                }
                                                p.sync_spatial = all_pos;
                                            }
                                        }
                                        let mut all_time =
                                            self.panes.iter().all(|p| p.sync_temporal);
                                        if ui
                                            .checkbox(&mut all_time, t!("manager.sync_time"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if !all_time && p.sync_temporal {
                                                    p.frame = shared_frame;
                                                }
                                                p.sync_temporal = all_time;
                                            }
                                        }
                                        // Visualization sync: share tone / details /
                                        // overlay across all panes.
                                        let mut all_ts = self.panes.iter().all(|p| p.sync_tone);
                                        if ui
                                            .checkbox(&mut all_ts, t!("manager.sync_visu"))
                                            .on_hover_text(t!("manager.sync_visu_all_hover"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if p.sync_tone == all_ts {
                                                    continue;
                                                }
                                                if !all_ts {
                                                    p.visual = shared_visual;
                                                }
                                                p.sync_tone = all_ts;
                                                p.overlay_tex = None; // tone re-renders via tone_sig
                                            }
                                        }
                                        // Geometry sync: share rotation across all panes.
                                        let mut all_geom =
                                            self.panes.iter().all(|p| p.sync_geometry);
                                        if ui
                                            .checkbox(&mut all_geom, t!("manager.sync_geom"))
                                            .on_hover_text(t!("manager.sync_geom_all_hover"))
                                            .changed()
                                        {
                                            for p in &mut self.panes {
                                                if p.sync_geometry == all_geom {
                                                    continue;
                                                }
                                                if !all_geom {
                                                    p.rotation = shared_rotation;
                                                    p.flip = shared_flip;
                                                }
                                                p.sync_geometry = all_geom;
                                            }
                                        }
                                        // Scale every media to the Control's size at
                                        // once. The Control never scales, so "all"
                                        // means every other pane; nothing to do with
                                        // a single media.
                                        let control = self.control;
                                        let others = || {
                                            self.panes
                                                .iter()
                                                .enumerate()
                                                .filter(move |&(i, _)| i != control)
                                        };
                                        let any_other = others().next().is_some();
                                        let all_scale = any_other && others().all(|(_, p)| p.scale);
                                        let [w, h] = self.panes[control].media.native_size();
                                        if ui
                                            .add_enabled(
                                                any_other,
                                                Toggle::new(all_scale, t!("manager.scale")),
                                            )
                                            .on_hover_text(t!(
                                                "manager.scale_all_hover",
                                                w = w,
                                                h = h
                                            ))
                                            .clicked()
                                        {
                                            for (i, p) in self.panes.iter_mut().enumerate() {
                                                if i != control {
                                                    p.scale = !all_scale;
                                                }
                                            }
                                        }
                                    });
                                    if ui
                                        .button(t!("manager.reload"))
                                        .on_hover_text(self.hover_for(
                                            Action::ReloadAll,
                                            &t!("manager.reload_all_hover"),
                                        ))
                                        .clicked()
                                    {
                                        self.deferred.push(Deferred::ReloadAll);
                                    }
                                    ui.end_row();
                                }

                                let mut to_remove = None;
                                let mut to_reload = None;
                                for i in 0..self.panes.len() {
                                    let row_top = ui.cursor().top();
                                    let row_start = shapes_mark(ui);
                                    let count = self.panes[i].media.frame_count();
                                    let resident = self.panes[i].media.resident_count();

                                    if ui.checkbox(&mut self.panes[i].visible, "").changed()
                                        && !self.panes[i].visible
                                    {
                                        self.reselect_if_hidden();
                                    }

                                    // The index doubles as a drag handle: grab the
                                    // ⠿ grip to reorder the media list.
                                    let handle = ui
                                        .add(
                                            egui::Label::new(
                                                egui::RichText::new(format!("⠿ {}", i + 1))
                                                    .monospace(),
                                            )
                                            .selectable(false) // drag it, don't select the text
                                            .sense(Sense::drag()),
                                        )
                                        .on_hover_text(t!("manager.drag_hover"));
                                    if handle.hovered() || self.manager_drag == Some(i) {
                                        ctx.set_cursor_icon(egui::CursorIcon::Grab);
                                    }
                                    if handle.drag_started() {
                                        self.manager_drag = Some(i);
                                        self.manager_grab = ctx
                                            .pointer_interact_pos()
                                            .map_or(0.0, |p| p.y - row_top);
                                    }

                                    let name = self.pane_name(i);
                                    ui.add(egui::Label::new(name).selectable(true));

                                    if count > 1 {
                                        ui.monospace(format!("{count}  ({resident}◈)"));
                                    } else {
                                        ui.monospace(t!("manager.still"));
                                    }

                                    if ui
                                        .selectable_label(self.current == i, "▢")
                                        .on_hover_text(self.hover_for(
                                            Action::SelectMedia(i),
                                            &t!("manager.single_hover"),
                                        ))
                                        .clicked()
                                    {
                                        self.focus_media(i);
                                        self.mode = Mode::Single;
                                    }

                                    ui.horizontal(|ui| {
                                        if ui.selectable_label(self.slot_a == i, "A").clicked() {
                                            self.slot_a = i;
                                        }
                                        if ui.selectable_label(self.slot_b == i, "B").clicked() {
                                            self.slot_b = i;
                                        }
                                    });

                                    ui.horizontal(|ui| {
                                        let mut ss = self.panes[i].sync_spatial;
                                        if ui.checkbox(&mut ss, t!("manager.sync_pos")).changed() {
                                            if !ss {
                                                self.panes[i].transform = shared_view;
                                            }
                                            self.panes[i].sync_spatial = ss;
                                        }
                                        let mut st = self.panes[i].sync_temporal;
                                        if ui.checkbox(&mut st, t!("manager.sync_time")).changed() {
                                            if !st {
                                                self.panes[i].frame = shared_frame;
                                            }
                                            self.panes[i].sync_temporal = st;
                                        }
                                        // Visualization sync: this pane follows the
                                        // shared tone / details / overlay. Toggling off
                                        // keeps its look.
                                        let mut ts = self.panes[i].sync_tone;
                                        if ui
                                            .checkbox(&mut ts, t!("manager.sync_visu"))
                                            .on_hover_text(t!("manager.sync_visu_hover"))
                                            .changed()
                                        {
                                            self.set_sync_tone(i, ts);
                                        }
                                        // Geometry sync: this pane follows the shared
                                        // rotation. Toggling off keeps its angle.
                                        let mut gs = self.panes[i].sync_geometry;
                                        if ui
                                            .checkbox(&mut gs, t!("manager.sync_geom"))
                                            .on_hover_text(t!("manager.sync_geom_hover"))
                                            .changed()
                                        {
                                            self.set_sync_geometry(i, gs);
                                        }
                                        // Scale: show this media nearest-resampled
                                        // to the Control's size (`sync_scales` applies
                                        // it). Meaningless on the Control itself.
                                        let is_control = self.control == i;
                                        let scale_hover = if is_control {
                                            t!("manager.scale_control_hover")
                                        } else {
                                            let [w, h] =
                                                self.panes[self.control].media.native_size();
                                            t!("manager.scale_hover", w = w, h = h)
                                        };
                                        let scale_on = self.panes[i].scale && !is_control;
                                        if ui
                                            .add_enabled(
                                                !is_control,
                                                Toggle::new(scale_on, t!("manager.scale")),
                                            )
                                            .on_hover_text(scale_hover.clone())
                                            .on_disabled_hover_text(scale_hover)
                                            .clicked()
                                        {
                                            self.panes[i].scale = !self.panes[i].scale;
                                        }
                                        // The Control pane is the shared clip-bounds
                                        // source (any media) and, when it's a sequence,
                                        // also drives the timeline / loop.
                                        if ui
                                            .add(Toggle::new(
                                                self.control == i,
                                                t!("manager.control"),
                                            ))
                                            .on_hover_text(t!("manager.control_hover"))
                                            .clicked()
                                            && self.control != i
                                        {
                                            let old_loop = self.loop_control();
                                            self.control = i;
                                            // A loop sub-range belongs to a specific
                                            // sequence; drop it only if the loop-driving
                                            // sequence actually changed (picking a still
                                            // as Control leaves the loop untouched).
                                            if self.loop_control() != old_loop {
                                                self.playback.loop_range = None;
                                            }
                                        }
                                    });

                                    ui.horizontal(|ui| {
                                        if ui
                                            .button(t!("manager.reload"))
                                            .on_hover_text(t!("manager.reload_hover"))
                                            .clicked()
                                        {
                                            to_reload = Some(i);
                                        }
                                        if ui.button("×").clicked() {
                                            to_remove = Some(i);
                                        }
                                    });
                                    // Marked before `end_row`, which paints the
                                    // *next* row's stripe: the stripes stay put,
                                    // as the slots the rows move between.
                                    rows.push(Row {
                                        id: self.panes[i].id,
                                        top: row_top,
                                        start: row_start,
                                        end: shapes_mark(ui),
                                    });
                                    ui.end_row();
                                }
                                rows_bottom = ui.cursor().top();

                                if let Some(i) = to_remove {
                                    self.deferred.push(Deferred::Remove(i));
                                }
                                if let Some(i) = to_reload {
                                    self.deferred.push(Deferred::Reload(i));
                                }
                            });
                    });

                // Live drag-reorder: while a ⠿ handle is held, the rows are
                // shown as if it were dropped — the others in the slots the drop
                // would give them, the held one under the pointer, over them —
                // and on release the move is recorded, to be applied once the
                // window closes. After it, the rows glide into place.
                let now = ctx.input(|i| i.time);
                let n = rows.len();
                let slot_top = |k: usize| rows[k].top;
                let slot_bottom = |k: usize| rows.get(k + 1).map_or(rows_bottom, |r| r.top);
                let drag = self.manager_drag.filter(|&f| f < n).and_then(|from| {
                    let p = ctx.pointer_latest_pos()?;
                    let h = slot_bottom(from) - slot_top(from);
                    let y = (p.y - self.manager_grab).clamp(slot_top(0), slot_top(n - 1));
                    let mid = y + h / 2.0;
                    let to = (0..n).rev().find(|&k| slot_top(k) <= mid).unwrap_or(0);
                    Some((from, y, to))
                });
                let glide = drag.is_some() || now < self.manager_settle;
                let layer = ui.layer_id();
                let mut lifted = None;
                for (k, row) in rows.iter().enumerate() {
                    let (target, time) = match drag {
                        Some((from, y, _)) if k == from => (y, 0.0),
                        Some((from, _, to)) => (slot_top(preview_slot(k, from, to)), GLIDE),
                        None => (row.top, if glide { GLIDE } else { 0.0 }),
                    };
                    let at = glide_to(
                        ctx,
                        Id::unique(("manager_row", row.id)),
                        Pos2::new(0.0, target),
                        time,
                    );
                    let offset = Vec2::new(0.0, at.y - row.top);
                    if drag.is_some_and(|(from, ..)| from == k) {
                        lifted = Some((row, offset));
                    } else {
                        shift_shapes(ctx, layer, row.start, row.end, offset, false);
                    }
                }
                if let Some((_, _, to)) = drag {
                    // The slot the row lands in, open under it.
                    let slot = Rect::from_x_y_ranges(
                        ui.max_rect().x_range(),
                        slot_top(to)..=slot_bottom(to),
                    );
                    ui.painter()
                        .rect_filled(slot, 0.0, ACCENT.gamma_multiply(0.15));
                    ui.painter()
                        .rect_stroke(slot, 0.0, (1.0, ACCENT), egui::StrokeKind::Inside);
                }
                if let Some((row, offset)) = lifted {
                    // The held row, outlined, over everything.
                    let mark = shapes_mark(ui);
                    let band = Rect::from_x_y_ranges(
                        ui.max_rect().x_range(),
                        row.top
                            ..=rows
                                .iter()
                                .find(|r| r.top > row.top)
                                .map_or(rows_bottom, |r| r.top),
                    );
                    ui.painter().rect_filled(band, 0.0, Color32::from_gray(27));
                    let behind = shapes_mark(ui);
                    shift_shapes(ctx, layer, row.start, row.end, offset, true);
                    ui.painter().rect_stroke(
                        band.translate(offset),
                        0.0,
                        (1.5, ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    // The backing plate goes with the row, under it.
                    shift_shapes(ctx, layer, mark, behind, offset, false);
                }
                if self.manager_drag.is_some() {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    if ctx.input(|i| i.pointer.any_released()) {
                        do_move = drag.map(|(from, _, to)| (from, to));
                        self.manager_drag = None;
                        self.manager_settle = now + GLIDE as f64;
                    }
                }
            });
        self.apply_dock(dock);
        self.show_manager = open;

        if let Some((from, to)) = do_move {
            if from != to && from < self.panes.len() && to < self.panes.len() {
                let p = self.panes.remove(from);
                self.panes.insert(to, p);
                remap_move(&mut self.current, from, to);
                if let Some(p) = &mut self.pending_current {
                    remap_move(p, from, to);
                }
                remap_move(&mut self.control, from, to);
                remap_move(&mut self.slot_a, from, to);
                remap_move(&mut self.slot_b, from, to);
            }
        }
    }

    /// Recompute pane `idx`'s cached histogram when its frame changes. The cache
    /// lives **on the pane** (not a single shared slot) so several open
    /// Transformations popups don't thrash one cache — each scan runs once per
    /// frame, not once per popup per repaint.
    pub(super) fn ensure_pane_histogram(&mut self, idx: usize) {
        let f = self.frame_disp(idx);
        let key = (self.panes[idx].id, f);
        if self.panes[idx].hist.as_ref().map(|h| h.key) == Some(key) {
            return;
        }
        if let Some(frame) = self.panes[idx].media.resident(f) {
            // On the budgeted pool: the histogram scan splits across cores for a
            // large frame, and this runs on the UI thread (`crate::cpu`).
            let data = crate::cpu::install(|| frame.level_histogram()).map(std::sync::Arc::new);
            self.panes[idx].hist = Some(HistCache {
                key,
                data,
                output: Default::default(),
            });
        }
    }

    pub(super) fn draw_settings(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        let mut dock = self
            .dock(ctx, PanelKind::Settings, t!("settings.title"))
            .auto_sized();
        let shown = egui::Window::new(t!("settings.title"))
            .id(Id::unique(SETTINGS_WINDOW))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 240.0))
            // Sized to its content both ways (see the Export window): nothing
            // inside fills the width — `fit_separator`, a fixed-width path field.
            .auto_sized()
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                ui.heading(t!("settings.interface"));
                ui.horizontal(|ui| {
                    ui.label(t!("settings.language"));
                    // The picker lists every language in its own name; changing it
                    // re-points rust-i18n immediately, so the window under the
                    // cursor redraws translated on the very next frame.
                    let cur = crate::settings::LANGUAGES
                        .iter()
                        .find(|(code, _)| *code == self.config.language)
                        .map(|(_, name)| *name)
                        .unwrap_or(crate::settings::DEFAULT_LANGUAGE);
                    egui::ComboBox::from_id_salt("language")
                        .selected_text(cur)
                        .show_ui(ui, |ui| {
                            for (code, name) in crate::settings::LANGUAGES {
                                if ui
                                    .selectable_label(self.config.language == code, name)
                                    .clicked()
                                {
                                    self.config.language = code.to_owned();
                                    crate::settings::apply_locale(code);
                                }
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.background"));
                    let mut c = self.pane_bg();
                    if ui.color_edit_button_srgba(&mut c).changed() {
                        self.config.background = [c.r(), c.g(), c.b()];
                    }
                    if ui
                        .add_enabled(
                            self.config.background != crate::settings::DEFAULT_BACKGROUND,
                            egui::Button::new(t!("settings.background_reset")),
                        )
                        .clicked()
                    {
                        self.config.background = crate::settings::DEFAULT_BACKGROUND;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.ui_scale"));
                    // Typed, and applied only on Enter / focus loss: rescaling
                    // the whole UI on every keystroke moved the field away
                    // under the cursor mid-edit (Escape keeps the old value).
                    let id = egui::Id::unique("settings_ui_scale");
                    if !ui.memory(|m| m.has_focus(id)) {
                        self.ui_scale_edit = format!("{:.2}", self.config.ui_scale);
                    }
                    let out = egui::TextEdit::singleline(&mut self.ui_scale_edit)
                        .id(id)
                        .desired_width(48.0)
                        .show(ui);
                    let resp = out.response.response;
                    let escaped = ui.input(|i| i.key_pressed(egui::Key::Escape));
                    if resp.lost_focus() && !escaped {
                        if let Some(v) = parse_ui_scale(&self.ui_scale_edit) {
                            self.config.ui_scale = v;
                        }
                    }
                    ui.label("×");
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.header_parents"));
                    ui.add(egui::Slider::new(&mut self.config.header_parents, 0..=5))
                        .on_hover_text(t!("settings.header_parents_hover"));
                });
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.config.cursor_dot, t!("settings.cursor_dot"))
                        .on_hover_text(t!("settings.cursor_dot_hover"));
                    // How the square is drawn — only meaningful while it's on.
                    if self.config.cursor_dot {
                        ui.checkbox(
                            &mut self.config.cursor_square_filled,
                            t!("settings.cursor_square_filled"),
                        )
                        .on_hover_text(t!("settings.cursor_square_filled_hover"));
                        ui.add(
                            egui::Slider::new(
                                &mut self.config.cursor_square_size,
                                crate::settings::CURSOR_SIZE,
                            )
                            .step_by(2.0)
                            .suffix(" px"),
                        )
                        .on_hover_text(t!("settings.cursor_square_size_hover"));
                    }
                });
                ui.checkbox(
                    &mut self.config.timeline_preview,
                    t!("settings.timeline_preview"),
                )
                .on_hover_text(t!("settings.timeline_preview_hover"));
                ui.add_space(8.0);
                fit_separator(ui);
                ui.heading(t!("settings.performance"));
                ui.checkbox(
                    &mut self.config.adaptive_render,
                    t!("settings.adaptive_render"),
                )
                .on_hover_text(t!("settings.adaptive_render_hover"));
                ui.horizontal(|ui| {
                    ui.label(t!("settings.frame_cache"));
                    ui.add(
                        egui::Slider::new(&mut self.config.cache_budget_mb, 128..=32768)
                            .suffix(" MiB")
                            .logarithmic(true),
                    )
                    .on_hover_text(t!("settings.frame_cache_hover"));
                    // The budget means nothing in the abstract — what matters is
                    // how far along the timeline it reaches with what's open.
                    if let Some(frames) = self.cache_budget_frames() {
                        let media = self.panes.len();
                        ui.weak(t!("settings.frame_cache_frames", n = frames))
                            .on_hover_text(t!(
                                "settings.frame_cache_frames_hover",
                                media = media,
                                size = self.frame_size_label()
                            ));
                    }
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.cpu_budget"));
                    ui.add(egui::Slider::new(
                        &mut self.config.cpu_budget,
                        crate::cpu::MIN..=crate::cpu::MAX,
                    ))
                    .on_hover_text(t!("settings.cpu_budget_hover"));
                    // The budget alone doesn't say where the threads go; show the
                    // split so raising it for one heavy job has a visible effect.
                    let (decode, rayon) = crate::cpu::split(self.config.cpu_budget);
                    ui.weak(t!(
                        "settings.cpu_budget_split",
                        decode = decode,
                        rayon = rayon
                    ));
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.jp2_detail"));
                    ui.add(
                        egui::Slider::new(&mut self.config.jp2_max_mp, 0..=512)
                            .suffix(" MP")
                            .logarithmic(true)
                            .custom_formatter(|n, _| {
                                if n < 1.0 {
                                    t!("settings.jp2_detail_full").into_owned()
                                } else {
                                    format!("{n:.0}")
                                }
                            }),
                    )
                    .on_hover_text(t!("settings.jp2_detail_hover"));
                    // A megapixel ceiling doesn't say what it does to the file in
                    // front of you; name the level the open panes landed on.
                    if let Some(note) = self.jp2_level_note() {
                        ui.weak(note);
                    }
                });
                // Shelved: offered only under `CIM_GPU=1`. The path is kept
                // compiled and tested, but it measured as a loss over VNC — see
                // `crate::gpu::exposed` for what was measured and why.
                if crate::gpu::exposed() {
                    ui.horizontal(|ui| {
                        ui.checkbox(
                            &mut self.config.hardware_accel,
                            t!("settings.hardware_accel"),
                        )
                        .on_hover_text(t!("settings.hardware_accel_hover"));
                        // What the toggle resolves to on *this* machine — which it
                        // can't say on its own, since asking for the GPU means
                        // nothing until you know whether there is a card to find.
                        let status = self.gpu_status();
                        ui.weak(status)
                            .on_hover_text(t!("settings.hardware_accel_hover"));
                        // The renderer is chosen once, before the window exists.
                        if self.config.hardware_accel != self.gpu_accel_active {
                            ui.weak(t!("settings.hardware_accel_restart"));
                        }
                    });
                }
                ui.add_space(8.0);
                fit_separator(ui);
                ui.heading(t!("settings.operators"));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(t!("settings.library_folder")).on_hover_text(t!(
                        "settings.library_folder_hover",
                        ops = crate::imageproc::Libs::EVERY_OPERATOR.names()
                    ));
                    if ui.button(t!("settings.browse")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.config.cpp_lib_dir = dir.to_string_lossy().into_owned();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.config.cpp_lib_dir)
                            .hint_text(t!("settings.library_folder_hint"))
                            .desired_width(LIB_DIR_W),
                    );
                });
                // Live found/not-found indicator for the operator libraries, by colour:
                // green all present, orange some, red none. A pure filesystem
                // check on the configured folder — it doesn't load anything.
                let dir = super::cpp_lib_dir(&self.config);
                let found = crate::imageproc::libs_present(dir.as_deref());
                ui.horizontal(|ui| {
                    let (color, msg) = if found.all() {
                        (
                            Color32::from_rgb(120, 210, 120),
                            t!("settings.libs_all").into_owned(),
                        )
                    } else if found.none() {
                        (
                            Color32::from_rgb(230, 120, 120),
                            t!("settings.libs_none").into_owned(),
                        )
                    } else {
                        (
                            Color32::from_rgb(240, 180, 90),
                            t!("settings.libs_some", libs = found.names()).into_owned(),
                        )
                    };
                    ui.colored_label(color, msg);
                });

                // What's actually loaded right now. Libraries auto-load when the
                // folder changes (see the `update` loop / `CimApp::load_cpp_libs`),
                // so this reflects the effect of the path above without any button.
                let libs = crate::imageproc::loaded();
                let loaded = if libs.none() {
                    t!("settings.libs_loaded_none")
                } else {
                    t!("settings.libs_loaded", libs = libs.names())
                };
                ui.label(egui::RichText::new(loaded).weak());
                ui.checkbox(
                    &mut self.config.force_ops_non_u16,
                    t!("settings.force_ops_non_u16"),
                )
                .on_hover_text(t!("settings.force_ops_non_u16_hover"));
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.config.gpu_operators, t!("settings.gpu_operators"))
                        .on_hover_text(t!("settings.gpu_operators_hover"));
                    draw_gpu_status(ui, self.config.gpu_operators);
                });
                // Settings save themselves shortly after an edit settles (see
                // `autosave_config`), so there's nothing to press.
            });
        // The shortcuts dock beside the window, like the export preview.
        if let Some(r) = shown {
            self.draw_shortcuts_window(ctx, r.response.rect);
        }
        self.apply_dock(dock);
        self.show_settings = open;
    }

    /// The keyboard shortcuts: a side panel of Settings, docked to its right
    /// edge (its left when there's no room), top-aligned with it and following
    /// it until dragged away — the export preview's behaviour. Framed with no
    /// margin, a header strip like the preview's.
    fn draw_shortcuts_window(&mut self, ctx: &egui::Context, settings: Rect) {
        let id = Id::unique("settings_shortcuts");
        // The list sets the width (the longest action name and chord, which
        // depend on the language): the header spans what it took last frame,
        // so the move button sits at the panel's right edge.
        let width_id = id.with("width");
        let width = ctx
            .data(|d| d.get_temp::<f32>(width_id))
            .unwrap_or(SHORTCUTS_W)
            .max(SHORTCUTS_W);
        let body = |this: &mut Self, ui: &mut egui::Ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            this.draw_shortcuts(ui);
            let used = ui.min_rect().width();
            ui.ctx().data_mut(|d| d.insert_temp(width_id, used));
        };
        if let Some(cell) = self.panel_placed(ctx, PanelKind::Shortcuts) {
            show_docked(ctx, PanelKind::Shortcuts, cell, None, |ui| body(self, ui));
            return;
        }
        let outer = ctx
            .memory(|m| m.area_rect(id))
            .map_or(width, |r| r.width().max(width));
        let shown = self
            .side_area(PanelKind::Shortcuts, id, dock_beside(ctx, settings, outer))
            .show(ctx, |ui| {
                egui::Frame::window(ui.style())
                    .inner_margin(0.0)
                    .show(ui, |ui| body(self, ui));
            });
        self.side_dragged(PanelKind::Shortcuts, &shown.response);
    }

    fn draw_shortcuts(&mut self, ui: &mut egui::Ui) {
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(t!("settings.shortcuts"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        self.dock_toggle_button(ui, PanelKind::Shortcuts);
                    });
                })
            });
        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 8,
                right: 8,
                top: 0,
                bottom: 8,
            })
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                self.draw_shortcut_list(ui);
            });
    }

    /// One action's row: its name, its chord (or the prompt while it is being
    /// rebound), and Rebind / Clear / Reset.
    fn draw_shortcut_row(&mut self, ui: &mut egui::Ui, action: Action) {
        ui.label(action.label());
        let chord = self.config.keybindings.chord_for(action);
        if self.rebinding == Some(action) {
            ui.colored_label(Color32::from_rgb(240, 200, 120), t!("settings.press_key"));
        } else {
            ui.monospace(chord.map(|c| c.name()).unwrap_or_else(|| "—".into()));
        }
        ui.horizontal(|ui| {
            if ui.button(t!("settings.rebind")).clicked() {
                self.rebinding = Some(action);
            }
            if ui.button(t!("settings.clear")).clicked() {
                self.config.keybindings.clear(action);
            }
            let default = crate::settings::Keybindings::default_for(action);
            let hover = match default {
                Some(c) => t!("settings.reset_one_hover", chord = c.name()),
                None => t!("settings.reset_one_unbound"),
            };
            if ui
                .add_enabled(
                    chord != default,
                    egui::Button::new(t!("settings.reset_one")),
                )
                .on_hover_text(hover.clone())
                .on_disabled_hover_text(hover)
                .clicked()
            {
                self.config.keybindings.reset(action);
            }
        });
        ui.end_row();
    }

    fn draw_shortcut_list(&mut self, ui: &mut egui::Ui) {
        ui.label(
            egui::RichText::new(t!("settings.shortcuts_help"))
                .weak()
                .small(),
        );
        ui.add_space(4.0);

        // A fixed height, not "whatever the window has left": the window
        // grows to last frame's content, and a scroll area sized from the
        // leftover space only ever gained the footer's height per frame —
        // so the list crept open a row at a time. Asking for the full
        // height up front (still shrinking to a shorter list) lets the
        // window take it all in the next frame.
        const KEYS_HEIGHT: f32 = 360.0;
        egui::ScrollArea::vertical()
            .max_height(KEYS_HEIGHT)
            .min_scrolled_height(KEYS_HEIGHT)
            .show(ui, |ui| {
                egui::Grid::new("keys")
                    .num_columns(3)
                    .striped(true)
                    .spacing([12.0, 6.0])
                    .show(ui, |ui| {
                        for (k, group) in crate::settings::ActionGroup::ALL.into_iter().enumerate()
                        {
                            // Bold, larger and set apart, so a group's name
                            // doesn't read as one more shortcut row.
                            bold_heading(ui, &group.label(), if k > 0 { 10.0 } else { 0.0 });
                            ui.end_row();
                            for action in Action::all() {
                                if action.group() == group {
                                    self.draw_shortcut_row(ui, action);
                                }
                            }
                        }
                    });
            });

        ui.add_space(8.0);
        ui.separator();
        if ui
            .button(t!("settings.reset"))
            .on_hover_text(t!("settings.reset_hover"))
            .clicked()
        {
            self.config.keybindings = Default::default();
            self.status.set(t!("status.settings_reset"));
        }
    }
}

/// Beside the "GPU operators" toggle: each GPU build the libraries offer and
/// how it stands — loaded (and, once warmed, whether it fell back to its CPU
/// code), or refused because its parameters differ from the CPU build's, the
/// reason on hover. Says so when no GPU build is loaded at all.
fn draw_gpu_status(ui: &mut egui::Ui, on: bool) {
    use crate::imageproc::{gpu_backend, gpu_mismatch, gpu_name, GpuBackend, Op};
    let mut any = false;
    for op in Op::ALL {
        if let Some(why) = gpu_mismatch(op) {
            any = true;
            ui.colored_label(
                Color32::from_rgb(240, 180, 90),
                t!("settings.gpu_refused", op = gpu_name(op)),
            )
            .on_hover_text(why);
        } else if op.gpu_available() {
            any = true;
            if on && gpu_backend(op) == GpuBackend::Cpu {
                ui.weak(format!("{}: {}", gpu_name(op), t!("settings.gpu_fallback")))
                    .on_hover_text(t!("settings.gpu_fallback_hover"));
            } else {
                ui.weak(gpu_name(op));
            }
        }
    }
    if !any {
        ui.weak(t!("settings.gpu_none"));
    }
}

/// One Media-manager row as laid out: its pane, its top, and the shapes it
/// painted (`util::shapes_mark`), which a drag moves.
struct Row {
    id: u64,
    top: f32,
    start: egui::layers::ShapeIdx,
    end: egui::layers::ShapeIdx,
}

/// The Settings UI-scale field's text as a scale: a factor (`1.25`, `1,25`,
/// `x1.25`) or a percentage (`125%`), held to the range the UI stays usable in.
fn parse_ui_scale(text: &str) -> Option<f32> {
    let t = text
        .trim()
        .trim_start_matches(['x', 'X'])
        .trim_end_matches('×');
    let (t, pct) = match t.strip_suffix('%') {
        Some(t) => (t, true),
        None => (t, false),
    };
    let v: f32 = t.trim().replace(',', ".").parse().ok()?;
    let v = if pct { v / 100.0 } else { v };
    v.is_finite().then(|| v.clamp(0.6, 2.0))
}

/// A heading in bold: the UI font has one weight (light), so the text is
/// painted twice, the second a fraction of a point to the right. `gap_above`
/// is left empty over it (a grid cell takes no `add_space`).
fn bold_heading(ui: &mut egui::Ui, text: &str, gap_above: f32) {
    const SIZE: f32 = 16.0;
    const EMBOLDEN: f32 = 0.7;
    let color = ui.visuals().strong_text_color();
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), FontId::proportional(SIZE), color);
    let size = galley.size() + Vec2::new(EMBOLDEN, gap_above);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let at = rect.min + Vec2::new(0.0, gap_above);
    let painter = ui.painter();
    painter.galley(at, galley.clone(), color);
    painter.galley(at + Vec2::new(EMBOLDEN, 0.0), galley, color);
}

#[cfg(test)]
mod tests {
    use super::parse_ui_scale;

    #[test]
    fn the_ui_scale_field_reads_factors_and_percentages() {
        assert_eq!(parse_ui_scale("1.25"), Some(1.25));
        assert_eq!(parse_ui_scale(" 1,5 "), Some(1.5));
        assert_eq!(parse_ui_scale("x1.2"), Some(1.2));
        assert_eq!(parse_ui_scale("150%"), Some(1.5));
        assert_eq!(parse_ui_scale("9"), Some(2.0));
        assert_eq!(parse_ui_scale("abc"), None);
        assert_eq!(parse_ui_scale(""), None);
    }
}
