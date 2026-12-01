//! The toolbar and the floating tool windows: media manager, and settings
//! (layout + keybindings).

use super::*;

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
                .id(egui::Id::new("toolbar_zoom"))
                .desired_width(48.0)
                .horizontal_align(egui::Align::Center);
            let mut out = field.show(ui);
            let resp = out.response.on_hover_text(t!("toolbar.zoom_hover"));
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
            if ui
                .selectable_label(self.show_manager, t!("toolbar.media"))
                .on_hover_text(self.hover_for(Action::ToggleManager, ""))
                .clicked()
            {
                self.show_manager = !self.show_manager;
            }
            if ui
                .selectable_label(self.show_transform, t!("toolbar.transformations"))
                .on_hover_text(
                    self.hover_for(Action::ToggleVis, &t!("toolbar.transformations_hover")),
                )
                .clicked()
            {
                self.show_transform = !self.show_transform;
            }
            // Only offered once some media has DAI beside it.
            if self.any_dai()
                && ui
                    .selectable_label(self.dai_panel.show, t!("toolbar.dai"))
                    .on_hover_text(self.hover_for(Action::ToggleDai, &t!("toolbar.dai_hover")))
                    .clicked()
            {
                self.dai_panel.show = !self.dai_panel.show;
            }
            if ui
                .selectable_label(false, t!("toolbar.compute"))
                .on_hover_text(self.hover_for(Action::OpenCompute, &t!("toolbar.compute_hover")))
                .clicked()
            {
                self.deferred.push(Deferred::CreateCompute);
            }
            if ui
                .selectable_label(self.export.show, t!("toolbar.export"))
                .on_hover_text(t!("toolbar.export_hover"))
                .clicked()
            {
                self.toggle_export();
            }
            if ui
                .selectable_label(self.show_viewcmd, t!("toolbar.view_cmd"))
                .on_hover_text(self.hover_for(Action::ToggleExport, &t!("toolbar.view_cmd_hover")))
                .clicked()
            {
                self.show_viewcmd = !self.show_viewcmd;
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
        let name = if cur < self.panes.len() {
            self.pane_name(cur)
        } else {
            String::new()
        };

        ui.horizontal(|ui| {
            // --- transport group ---
            let play = if self.playback.playing {
                t!("frame_bar.pause")
            } else {
                t!("frame_bar.play")
            };
            if ui
                .button(play)
                .on_hover_text(self.hover_for(Action::PlayPause, ""))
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
            if ui
                .selectable_label(self.playback.loop_playback, t!("frame_bar.loop"))
                .on_hover_text(t!("frame_bar.loop_hover"))
                .clicked()
            {
                self.playback.loop_playback = !self.playback.loop_playback;
            }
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
            // 1-based start/end fields (typeable or draggable). Editing either
            // sets a sub-range; they mirror the timeline brackets.
            let (lo, hi) = self.loop_bounds(len);
            let last = len.saturating_sub(1);
            let (mut s, mut e) = (lo, hi);
            ui.label("[");
            let s_resp = ui.add(egui::DragValue::new(&mut s).range(0..=hi).speed(0.25));
            ui.label("–");
            let e_resp = ui.add(egui::DragValue::new(&mut e).range(lo..=last).speed(0.25));
            ui.label("]");
            if s_resp.changed() {
                self.playback.loop_range = Some((s.min(hi), hi));
            }
            if e_resp.changed() {
                self.playback.loop_range = Some((lo, e.clamp(lo, last)));
            }
            ui.separator();

            // --- rate / load group ---
            ui.add(
                egui::Slider::new(&mut self.playback.fps, 1.0..=MAX_PLAY_FPS)
                    .suffix(" fps")
                    .fixed_decimals(0),
            );
            // Fast-forward stride: decode 1 of every N frames, skim the N-1 in
            // between by header only. Affects Load all and playback. 1 = every frame.
            ui.label(t!("frame_bar.step"));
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
            ui.separator();
            ui.strong(ellipsize(&name, 80));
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
                    .horizontal_align(egui::Align::Max)
                    .font(egui::TextStyle::Monospace);
                let resp = ui.add(field);
                if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    // Commit the typed target on Enter (focus is already lost here,
                    // so this must be checked before the not-focused sync below).
                    // Try a fast jump first (instant on a regular layout); it
                    // falls back to riding the frontier when that isn't possible.
                    if let Ok(target) = self.frame_edit.trim().parse::<usize>() {
                        self.do_fast_jump(target);
                    }
                    self.frame_edit = self.step_origin().to_string();
                } else if !resp.has_focus() {
                    // Keep the buffer showing the live frame while not editing —
                    // or, while a seek catches up, the frame it is heading to,
                    // so queued steps count up as they're pressed.
                    self.frame_edit = self.step_origin().to_string();
                }
                ui.monospace(t!("frame_bar.frame"));
                // What actually reaches the screen, next to the fps asked for on
                // the left — they part when decoding or rendering can't keep up.
                let now = ui.input(|i| i.time);
                let hz = self.playback.shown.hz(now);
                ui.monospace(t!("frame_bar.shown_hz", hz = format!("{hz:.0}")))
                    .on_hover_text(t!("frame_bar.shown_hz_hover"));
                if hz > 0.0 {
                    // Nothing else repaints once playback stops; let it fall to 0.
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(250));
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

        // Frames resident in memory, in the accent colour. Merge contiguous
        // runs so a long cached span is one rect (cheap, and reads as solid).
        let mut res: Vec<usize> = self
            .panes
            .get(self.transport())
            .map(|p| {
                p.media
                    .resident_frames()
                    .into_iter()
                    .map(|(i, _, _)| i)
                    .collect()
            })
            .unwrap_or_default();
        res.sort_unstable();
        let cell = rect.width() / span; // px per frame
        let mut runs: Vec<(usize, usize)> = Vec::new();
        for k in res {
            match runs.last_mut() {
                Some(last) if k == last.1 + 1 => last.1 = k,
                _ => runs.push((k, k)),
            }
        }
        let loaded = ACCENT;
        for (a, b) in runs {
            let xa = (x_of(a) - cell / 2.0).max(rect.left());
            let xb = (x_of(b) + cell / 2.0).min(rect.right());
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(xa, rect.top()), Pos2::new(xb, rect.bottom())),
                0.0,
                loaded,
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
                    Some(true) => self.playback.loop_range = Some((f.min(hi), hi)),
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
        let cmd = self.view_command();
        egui::Window::new(t!("viewcmd.title"))
            .open(&mut open)
            .default_pos(window_pos(ctx, 560.0))
            .resizable(true)
            .default_width(560.0)
            .show(ctx, |ui| {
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
                ui.add_space(6.0);
                if ui
                    .button(t!("viewcmd.copy"))
                    .on_hover_text(t!("viewcmd.copy_hover"))
                    .clicked()
                {
                    self.copy_view_command(ui.ctx());
                }
            });
        self.show_viewcmd = open;
    }

    /// The `CIM_DEBUG` profiler window: one row per pipeline stage (read →
    /// display) with last / average / min / max times over the recent window, so
    /// the slowest stage stands out. Only reachable when `crate::debug::enabled()`.
    pub(super) fn draw_debug(&mut self, ctx: &egui::Context) {
        use crate::debug::Stage;
        let mut open = self.show_debug;
        egui::Window::new(t!("debug.title"))
            .open(&mut open)
            .default_pos(window_pos(ctx, 440.0))
            .resizable(true)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.label(t!("debug.intro"));
                ui.add_space(6.0);

                let ms =
                    |v: Option<f64>| v.map(|v| format!("{v:.2}")).unwrap_or_else(|| "—".into());
                let row = |ui: &mut egui::Ui, name: std::borrow::Cow<'_, str>, s: &Stage| {
                    ui.label(name);
                    ui.monospace(ms(s.last()));
                    ui.monospace(ms(s.avg()));
                    ui.monospace(ms(s.min()));
                    ui.monospace(ms(s.max()));
                    ui.monospace(format!("{}", s.count()));
                    ui.end_row();
                };

                egui::Grid::new("debug_timings")
                    .num_columns(6)
                    .striped(true)
                    .spacing([14.0, 6.0])
                    .show(ui, |ui| {
                        ui.strong(t!("debug.col_stage"));
                        ui.strong(t!("debug.col_last"));
                        ui.strong(t!("debug.col_avg"));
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
                        row(ui, t!("debug.stage_update"), &m.frame);
                    });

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
            self.shared_view.needs_fit = true;
            for p in &mut self.panes {
                p.transform.needs_fit = true;
            }
        }
    }

    pub(super) fn draw_manager(&mut self, ctx: &egui::Context) {
        let mut open = self.show_manager;
        let shared_view = self.shared_view;
        let shared_frame = self.shared_frame;
        let shared_visual = self.shared_visual;
        let shared_rotation = self.shared_rotation;

        // Row drag-to-reorder: rows collects each media row's (vec index, screen
        // y-band) so a drop can be mapped to a target; do_move carries the
        // resolved (from, to) out to be applied after the window closes.
        let mut rows: Vec<(usize, egui::Rangef)> = Vec::new();
        let mut do_move: Option<(usize, usize)> = None;

        egui::Window::new(format!("☰ {}", t!("manager.title")))
            .open(&mut open)
            .default_pos(window_pos(ctx, 560.0))
            // Width stays user-resizable, but let the height auto-size so the
            // window grows to include every media row (the inner ScrollArea only
            // kicks in once the list is taller than the screen).
            .resizable([true, false])
            .default_width(560.0)
            .show(ctx, |ui| {
                if self.panes.is_empty() {
                    ui.label(t!("manager.empty"));
                    return;
                }

                // Cap at ~the screen height so an auto-sizing window doesn't grow
                // off-screen; below that the ScrollArea shrinks to content so every
                // row shows without scrolling.
                let max_h = ctx.screen_rect().height() * 0.85;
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
                                                egui::SelectableLabel::new(
                                                    all_scale,
                                                    t!("manager.scale"),
                                                ),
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
                                        .small_button("⟳")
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
                                    }
                                    rows.push((i, handle.rect.y_range()));

                                    let name = self.pane_name(i);
                                    ui.label(name);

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
                                                egui::SelectableLabel::new(
                                                    scale_on,
                                                    t!("manager.scale"),
                                                ),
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
                                            .selectable_label(
                                                self.control == i,
                                                t!("manager.control"),
                                            )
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
                                            .small_button(t!("manager.reload"))
                                            .on_hover_text(t!("manager.reload_hover"))
                                            .clicked()
                                        {
                                            to_reload = Some(i);
                                        }
                                        if ui.small_button("×").clicked() {
                                            to_remove = Some(i);
                                        }
                                    });
                                    ui.end_row();
                                }

                                if let Some(i) = to_remove {
                                    self.deferred.push(Deferred::Remove(i));
                                }
                                if let Some(i) = to_reload {
                                    self.deferred.push(Deferred::Reload(i));
                                }
                            });
                    });

                // Drag-reorder feedback + drop resolution. While a ⠿ handle is
                // held, draw an amber insertion marker on the target row; on
                // release, record the move to apply once the window closes.
                if let Some(from) = self.manager_drag {
                    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
                    let ptr = ctx.input(|i| i.pointer.interact_pos());
                    let target = ptr.and_then(|p| drop_target(&rows, p.y));
                    // Tint the row in motion so it's clear which one is dragging.
                    if let Some(&(_, band)) = rows.iter().find(|(idx, _)| *idx == from) {
                        ui.painter().rect_filled(
                            Rect::from_x_y_ranges(ui.max_rect().x_range(), band),
                            0.0,
                            Color32::from_rgba_unmultiplied(ACCENT.r(), ACCENT.g(), ACCENT.b(), 80),
                        );
                    }
                    if let Some(to) = target {
                        if to != from {
                            if let Some(&(_, band)) = rows.iter().find(|(idx, _)| *idx == to) {
                                let y = if to > from { band.max } else { band.min };
                                ui.painter().hline(
                                    ui.max_rect().x_range(),
                                    y,
                                    Stroke::new(2.0_f32, Color32::from_rgb(240, 200, 80)),
                                );
                            }
                        }
                    }
                    if ctx.input(|i| i.pointer.any_released()) {
                        do_move = target.map(|to| (from, to));
                        self.manager_drag = None;
                    }
                }
            });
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
            let data = crate::cpu::install(|| frame.histogram_display(256));
            self.panes[idx].hist = Some(HistCache { key, data });
        }
    }

    /// The pane's histogram, with its **tone curve** over it whenever the tone
    /// maps through one (Linear / Colormap, not a mask): native value across —
    /// the histogram's own axis, widened to take in the curve's ends — display
    /// level `0..=255` up.
    ///
    /// The curve's points are handles: drag one to move it, left-click the
    /// graph to add one there (and keep dragging it), right-click one to remove
    /// it. Any edit makes `tone` a **manual** curve (`ToneOptions::curve`),
    /// seeded from the automatic one on screen so nothing jumps; the clip row's
    /// Reset returns to automatic. Under "Share clip" the curve is the Control's
    /// and is shown read-only.
    pub(super) fn draw_histogram(
        &self,
        ui: &mut egui::Ui,
        idx: usize,
        contrast: ContrastMode,
        tone: &mut ToneOptions,
    ) {
        let (rect, resp) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), 140.0),
            Sense::click_and_drag(),
        );
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::from_gray(16));

        let Some(hist) = &self.panes[idx].hist else {
            return;
        };
        let data = &hist.data;

        // Whole numbers (integer sources) print plainly; floats get 4 digits.
        let fmt = |v: f32| -> String {
            if v.fract() == 0.0 {
                format!("{}", v as i64)
            } else {
                format!("{v:.4}")
            }
        };

        // The curve this pane renders through: the one being edited, else the
        // automatic one `stage` computes (or the Control's, under Share clip).
        let frame = self.panes[idx].media.resident(self.frame_disp(idx));
        let integer = frame.as_ref().is_some_and(|f| !f.is_float());
        let mut curve = frame
            .filter(|f| !contrast.full_range() && !f.is_mask())
            .map(|f| match tone.curve.filter(|_| !tone.share_clip) {
                Some(c) => c,
                None => self.tone_curve(idx, &f),
            });
        let editable = curve.is_some() && !tone.share_clip;

        // The value axis: the frame's extent, widened to the curve's ends. Under
        // global statistics (the pane's own, or the Control's it shares) it is
        // the extent of every frame in memory instead, so the axis — and the
        // curve's ends pinned to that extent — hold still while the sequence
        // plays and only the frame's histogram moves under them.
        let global = curve.and(if tone.share_clip {
            self.control_global_bounds()
        } else {
            self.global_bounds(idx)
        });
        let (mut a0, mut a1) = match global {
            Some((lo, hi)) => (lo.min(data.min), hi.max(data.max)),
            None => (data.min, data.max),
        };
        if let Some(c) = &curve {
            a0 = a0.min(c.lo());
            a1 = a1.max(c.hi());
        }
        if a1.partial_cmp(&a0) != Some(std::cmp::Ordering::Greater) {
            a1 = a0 + 1.0; // a flat frame: any non-empty axis
        }
        let span = a1 - a0;
        let x_of = |v: f32| rect.left() + (v - a0) / span * rect.width();
        let y_of = |l: f32| rect.bottom() - l / crate::curve::LEVEL_MAX * rect.height();
        // A pointer position as a curve point: values whole for an integer
        // source, levels whole always, both inside the graph.
        let point_at = |pos: Pos2| -> [f32; 2] {
            let x = pos.x.clamp(rect.left(), rect.right());
            let mut v = a0 + (x - rect.left()) / rect.width() * span;
            if integer {
                v = v.round();
            }
            let y = pos.y.clamp(rect.top(), rect.bottom());
            let l = (rect.bottom() - y) / rect.height() * crate::curve::LEVEL_MAX;
            [v.clamp(a0, a1), l.round()]
        };
        // The handle under `pos`, nearest first.
        let hit = |c: &Curve, pos: Pos2| -> Option<usize> {
            c.points()
                .iter()
                .enumerate()
                .map(|(i, p)| (i, Pos2::new(x_of(p[0]), y_of(p[1])).distance(pos)))
                .filter(|&(_, d)| d <= CURVE_HANDLE_HIT)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(i, _)| i)
        };

        let hist_rect = if curve.is_some() {
            Rect::from_x_y_ranges(x_of(data.min)..=x_of(data.max), rect.y_range())
        } else {
            rect
        };
        let peak_val = draw_hist_curves(&painter, hist_rect, data);

        let pointer = ui.input(|i| i.pointer.interact_pos());
        let drag_id = resp.id.with("curve_drag");
        let mut active = None;
        if let (Some(c), true) = (curve.as_mut(), editable) {
            let mut edited = false;
            let mut dragging: Option<usize> = ui.data(|d| d.get_temp(drag_id));
            if !ui.input(|i| i.pointer.primary_down()) {
                dragging = None;
            }
            if let Some(pos) = pointer {
                // Press: grab the handle under the pointer, or add a point there.
                if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                    dragging = hit(c, pos).or_else(|| {
                        edited = true;
                        c.insert(point_at(pos))
                    });
                }
                if let Some(i) = dragging.filter(|_| resp.dragged()) {
                    c.set(i, point_at(pos));
                    edited = true;
                }
                if resp.secondary_clicked() {
                    if let Some(i) = hit(c, pos) {
                        edited |= c.remove(i);
                    }
                }
            }
            ui.data_mut(|d| match dragging {
                Some(i) => d.insert_temp(drag_id, i),
                None => d.remove::<usize>(drag_id),
            });
            if edited {
                tone.curve = Some(*c);
            }
            active =
                dragging.or_else(|| pointer.filter(|_| resp.hovered()).and_then(|p| hit(c, p)));
            if resp.hovered() || dragging.is_some() {
                ui.ctx().set_cursor_icon(match (dragging, active) {
                    (Some(_), _) => egui::CursorIcon::Grabbing,
                    (None, Some(_)) => egui::CursorIcon::Grab,
                    (None, None) => egui::CursorIcon::Crosshair,
                });
            }
        }

        if let Some(c) = &curve {
            let col = Color32::from_rgb(90, 170, 255);
            let mut line = vec![Pos2::new(rect.left(), y_of(c.level(a0)))];
            line.extend(c.points().iter().map(|p| Pos2::new(x_of(p[0]), y_of(p[1]))));
            line.push(Pos2::new(rect.right(), y_of(c.level(a1))));
            painter.add(egui::Shape::line(line, Stroke::new(1.5_f32, col)));
            if editable {
                // The handles sit on their own layer just above the panel's,
                // unclipped by the graph and the window, so a point at an
                // edge (the ends usually are) shows whole, over the border
                // and the rows below rather than half-hidden under them.
                let parent = ui.layer_id();
                let layer = egui::LayerId::new(parent.order, parent.id.with("curve_handles"));
                ui.ctx().set_sublayer(parent, layer);
                let painter = ui.ctx().layer_painter(layer);
                for (i, p) in c.points().iter().enumerate() {
                    let fill = if active == Some(i) {
                        Color32::WHITE
                    } else {
                        Color32::from_gray(16)
                    };
                    painter.circle(
                        Pos2::new(x_of(p[0]), y_of(p[1])),
                        4.0,
                        fill,
                        Stroke::new(1.5_f32, col),
                    );
                }
            }
            // The grabbed / hovered point's exact mapping, top left.
            if let Some([v, l]) = active.map(|i| c.points()[i]) {
                painter.text(
                    rect.left_top() + Vec2::new(4.0, 2.0),
                    egui::Align2::LEFT_TOP,
                    format!("{} → {}", fmt(v), l as u8),
                    egui::FontId::monospace(11.0),
                    Color32::WHITE,
                );
            }
        }
        if editable && active.is_none() {
            resp.on_hover_text(t!("transform.curve_hover"));
        }

        // True value extent under the graph: min at left, max at right, and the
        // peak (mode) value centred between them in the tick's amber (mono only).
        // Bound this row to one text line: `ui.columns` passes the full available
        // height down to its children, and the centered layouts below would grab it
        // — in a `scroll(false)` window (unbounded height) that inflates the content
        // and pins the window to its maximum height. `allocate_ui` caps it.
        let row_h = ui.text_style_height(&egui::TextStyle::Monospace);
        ui.allocate_ui(Vec2::new(ui.available_width(), row_h), |ui| {
            ui.columns(3, |cols| {
                cols[0].monospace(format!("min {}", fmt(data.min)));
                if let Some(pv) = peak_val {
                    cols[1].vertical_centered(|ui| {
                        ui.label(
                            egui::RichText::new(format!("peak {}", fmt(pv)))
                                .monospace()
                                .color(Color32::from_rgb(240, 200, 80)),
                        );
                    });
                }
                cols[2].with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.monospace(format!("max {}", fmt(data.max)));
                });
            });
        });
    }

    pub(super) fn draw_settings(&mut self, ctx: &egui::Context) {
        let mut open = self.show_settings;
        egui::Window::new(format!("⚙ {}", t!("settings.title")))
            .open(&mut open)
            .default_pos(window_pos(ctx, 240.0))
            .resizable(true)
            // Start narrow and let the content widen it, like the Export panel:
            // a resizable window only ever *grows* to its content (egui's
            // `Resize` keeps the larger of its size and the content's), so a
            // wide default left empty space right of every row.
            .default_width(240.0)
            .show(ctx, |ui| {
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
                    ui.label(t!("settings.max_columns"));
                    ui.add(egui::Slider::new(&mut self.config.max_columns, 1..=8));
                });
                ui.horizontal(|ui| {
                    ui.label(t!("settings.ui_scale"));
                    ui.add(
                        egui::Slider::new(&mut self.config.ui_scale, 0.6..=2.0)
                            .suffix("×")
                            .fixed_decimals(2),
                    );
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
                    }
                });
                ui.checkbox(
                    &mut self.config.timeline_preview,
                    t!("settings.timeline_preview"),
                )
                .on_hover_text(t!("settings.timeline_preview_hover"));
                ui.add_space(8.0);
                ui.separator();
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
                ui.separator();
                ui.heading(t!("settings.operators"));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.label(t!("settings.library_folder")).on_hover_text(t!(
                        "settings.library_folder_hover",
                        ops = crate::imageproc::Libs {
                            lut_alpha: true,
                            boost: true,
                            details: true,
                            lut_alpha_gpu: false,
                        }
                        .names()
                    ));
                    if ui.button(t!("settings.browse")).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            self.config.cpp_lib_dir = dir.to_string_lossy().into_owned();
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.config.cpp_lib_dir)
                            .hint_text(t!("settings.library_folder_hint"))
                            .desired_width(f32::INFINITY),
                    );
                });
                // Live found/not-found indicator for the operator libraries: green
                // ✔ all present, orange ✔ some, red ✖ none. A pure filesystem
                // check on the configured folder — it doesn't load anything.
                let dir = super::cpp_lib_dir(&self.config);
                let found = crate::imageproc::libs_present(dir.as_deref());
                ui.horizontal(|ui| {
                    let (icon, color, msg) = if found.all() {
                        (
                            "✔",
                            Color32::from_rgb(120, 210, 120),
                            t!("settings.libs_all").into_owned(),
                        )
                    } else if found.none() {
                        (
                            "✖",
                            Color32::from_rgb(230, 120, 120),
                            t!("settings.libs_none").into_owned(),
                        )
                    } else {
                        (
                            "✔",
                            Color32::from_rgb(240, 180, 90),
                            t!("settings.libs_some", libs = found.names()).into_owned(),
                        )
                    };
                    ui.colored_label(color, egui::RichText::new(icon).strong());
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

                ui.add_space(8.0);
                ui.separator();
                ui.heading(t!("settings.shortcuts"));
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
                                for action in Action::all() {
                                    ui.label(action.label());
                                    let key_txt = self
                                        .config
                                        .keybindings
                                        .chord_for(action)
                                        .map(|c| c.name())
                                        .unwrap_or_else(|| "—".into());
                                    if self.rebinding == Some(action) {
                                        ui.colored_label(
                                            Color32::from_rgb(240, 200, 120),
                                            t!("settings.press_key"),
                                        );
                                    } else {
                                        ui.monospace(key_txt);
                                    }
                                    ui.horizontal(|ui| {
                                        if ui.small_button(t!("settings.rebind")).clicked() {
                                            self.rebinding = Some(action);
                                        }
                                        if ui.small_button(t!("settings.clear")).clicked() {
                                            self.config.keybindings.clear(action);
                                        }
                                    });
                                    ui.end_row();
                                }
                            });
                    });

                ui.add_space(8.0);
                ui.separator();
                // Settings save themselves shortly after an edit settles (see
                // `autosave_config`), so there's nothing to press — only a way
                // back to the default **shortcuts** (the other settings are each a
                // single control, put back by hand), saved the same way.
                ui.horizontal(|ui| {
                    if ui
                        .button(t!("settings.reset"))
                        .on_hover_text(t!("settings.reset_hover"))
                        .clicked()
                    {
                        self.config.keybindings = Default::default();
                        self.status.set(t!("status.settings_reset"));
                    }
                    ui.label(
                        egui::RichText::new(t!("settings.autosave_note"))
                            .weak()
                            .small(),
                    );
                });
            });
        self.show_settings = open;
    }
}
