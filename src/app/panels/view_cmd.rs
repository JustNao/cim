//! The View command window, and the IFD offsets its *Add offsets* pins
//! (§11).

use super::*;

impl CimApp {
    /// The "View command" window: shows the `cim …` line that reopens the
    /// current files at this exact view, with a button to copy it.
    pub(in crate::app) fn draw_viewcmd(&mut self, ctx: &egui::Context) {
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
                        WARN,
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
                        WARN,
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
    pub(in crate::app) fn drive_viewcmd_offsets(&mut self) {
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
    pub(in crate::app) fn viewcmd_start(&self) -> CmdStart {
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
}
