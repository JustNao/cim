//! Keyboard actions, playback advancement, and file drops.

use super::*;
use std::sync::Arc;

impl CimApp {
    /// Build a button's hover tooltip prefixed with the current shortcut for the
    /// action the button replicates: `"Ctrl+R. <desc>"`, or just `"Ctrl+R"` when
    /// the button had no description. Reads the live keybinding, so a rebind is
    /// reflected immediately; an unbound action falls back to `desc` unchanged.
    /// Show or hide the magnifying glass (its key and its rail button). Every
    /// use starts afresh at the default magnification.
    pub(super) fn toggle_lens(&mut self) {
        self.lens = match self.lens {
            Some(_) => None,
            None => Some(canvas::LENS_DEFAULT),
        };
    }

    pub(super) fn hover_for(&self, action: Action, desc: &str) -> String {
        match self.config.keybindings.chord_for(action) {
            Some(c) if desc.is_empty() => c.name(),
            Some(c) => format!("{}. {}", c.name(), desc),
            None => desc.to_string(),
        }
    }

    /// Step the transport `s` frames forward or back, within the active loop
    /// window (the same one playback obeys), not the whole timeline — and on
    /// the timeline the transport drives, which is the focused pane's own when
    /// it is temporally unsynced (§8). A stride that would overshoot the
    /// window's edge stops on it; from the edge it wraps.
    ///
    /// Steps **queue**: a step starts from the frame the timeline is already
    /// heading to (a pending seek), not the one on screen, so pressing `n`
    /// times moves `n` strides however slowly they load. One past the
    /// discovered frontier arms a seek there, which rides the frontier
    /// (headers only) and lands on it.
    ///
    /// Under a DAI filter the strides count the frames that pass it.
    pub(super) fn step_frames(&mut self, s: usize, forward: bool) {
        let s = s.max(1);
        self.playback.prefetch = None; // a step abandons any in-flight playback step
        let tl = self.transport_len();
        let (lo, hi) = self.loop_bounds(tl);
        let full = self.loop_to_end();
        let known_end = !full || self.transport_at_end();
        let f = self.step_origin();
        if let Some(pass) = self.timeline_pass() {
            let walk = Walk {
                lo,
                hi,
                full,
                at_end: known_end,
                looping: true,
                reverse: !forward,
                pass: Some(Arc::clone(&pass)),
            };
            match walk.land(f, s) {
                Land::To(t) => self.transport_seek(t),
                // Past the frontier: to the frame itself when the DAI tells
                // which one passes, else discover on until it does.
                Land::Hold => match pass.within(f + 1, usize::MAX).get(s - 1) {
                    Some(&t) if !self.transport_own() => self.seek_to(t),
                    _ => self.walk_ahead(self.transport(), tl + self.walk_lookahead()),
                },
                Land::Stop => {}
            }
            return;
        }
        if forward {
            if lo <= f && f + s <= hi {
                self.transport_seek(f + s);
            } else if lo <= f && f < hi && known_end {
                self.transport_seek(hi); // the short stride onto a real end
            } else if known_end {
                // Wrap: at a sub-range's edge, or the full range's once its
                // length is known.
                self.transport_seek(lo);
            } else if !self.transport_own() {
                self.seek_to(f + s); // past the frontier: queue it
            }
            // else (a pane's own playhead) hold at the frontier; lookahead
            // extends it shortly
        } else if f > hi && full {
            self.seek_to(f.saturating_sub(s).max(lo)); // past the frontier: stays queued
        } else if lo + s <= f && f <= hi {
            self.transport_seek(f - s);
        } else if lo < f && f <= hi {
            self.transport_seek(lo);
        } else if known_end {
            self.transport_seek(hi); // wrap, as forward
        }
    }

    /// The wheel over a pane, if it scrubs the timeline rather than zooming:
    /// with **Ctrl** a frame at a time, with **Ctrl+Shift** by the Step value
    /// (on or off) — up goes back, down forward, like scrolling down a list of
    /// frames. Shift alone still zooms. `true` when it scrubbed.
    pub(super) fn wheel_scrub(&mut self, scroll: f32, ctx: &egui::Context) -> bool {
        let m = ctx.input(|i| i.modifiers);
        if !m.ctrl {
            return false;
        }
        let s = if m.shift {
            self.playback.fast_forward.max(1)
        } else {
            1
        };
        self.step_frames(s, scroll < 0.0);
        true
    }

    pub(super) fn apply_action(&mut self, action: Action, ctx: &egui::Context) {
        let n = self.panes.len();
        match action {
            Action::ToggleView => {
                self.mode = match self.mode {
                    Mode::Grid => Mode::Single,
                    Mode::Single => Mode::Ab,
                    Mode::Ab => Mode::Grid,
                };
            }
            Action::ViewGrid => self.mode = Mode::Grid,
            Action::ViewSingle => self.mode = Mode::Single,
            Action::ViewAb => self.mode = Mode::Ab,
            // From a switch still waiting on its render, so repeated presses
            // keep stepping.
            Action::NextMedia if n > 0 => {
                self.focus_media((self.pending_current.unwrap_or(self.current) + 1) % n)
            }
            Action::PrevMedia if n > 0 => {
                self.focus_media((self.pending_current.unwrap_or(self.current) + n - 1) % n)
            }
            // By the Step stride, like playback.
            Action::NextFrame => self.step_frames(self.playback.stride(), true),
            Action::PrevFrame => self.step_frames(self.playback.stride(), false),
            // By the Step value, on or off (Ctrl+Shift+wheel's stride).
            Action::NextStep => self.step_frames(self.playback.fast_forward.max(1), true),
            Action::PrevStep => self.step_frames(self.playback.fast_forward.max(1), false),
            Action::LoopStartHere => self.loop_here(true),
            Action::LoopEndHere => self.loop_here(false),
            Action::ResetView => {
                self.shared_view.request_fit();
                for p in &mut self.panes {
                    p.transform.request_fit();
                }
            }
            Action::ActualSize if n > 0 => {
                let size = self.panes[self.current].media.size();
                self.view_mut(self.current).actual_size(size);
            }
            Action::ZoomIn if n > 0 => {
                let a = self.main_area();
                self.view_mut(self.current).zoom_at(1.25, a.center(), a);
            }
            Action::ZoomOut if n > 0 => {
                let a = self.main_area();
                self.view_mut(self.current)
                    .zoom_at(1.0 / 1.25, a.center(), a);
            }
            Action::LoadAll => self.load_all(),
            Action::OpenFiles => self.open_dialog(ctx),
            Action::ToggleSettings => self.show_settings = !self.show_settings,
            Action::ToggleManager => self.show_manager = !self.show_manager,
            Action::ToggleVis => {
                // The single global Transformations panel (its contents track the
                // selected pane).
                self.show_transform = !self.show_transform;
            }
            Action::ToggleDai => self.dai_panel.show = !self.dai_panel.show,
            Action::ToggleLayers => self.show_layers = !self.show_layers,
            // As its rail button: only with an agent to talk to.
            Action::ToggleAgent => {
                if self.agent_connected() {
                    self.chats.show = !self.chats.show;
                }
            }
            Action::ToggleViewCmd => self.show_viewcmd = !self.show_viewcmd,
            Action::ToggleExport => self.toggle_export(),
            Action::OpenCompute => self.deferred.push(Deferred::CreateCompute),
            Action::PlayPause => self.playback.playing = !self.playback.playing,
            Action::ReloadMedia if n > 0 => self
                .deferred
                .push(Deferred::Reload(self.current.min(n - 1))),
            Action::ReloadAll => self.deferred.push(Deferred::ReloadAll),
            Action::HideMedia if n > 0 => {
                self.panes[self.current.min(n - 1)].visible = false;
                self.reselect_if_hidden();
            }
            Action::ToggleChrome => self.toggle_chrome(ctx),
            Action::ToggleOverlay if n > 0 => {
                // The selected pane's effective overlay (the shared one when
                // tone-synced, so every synced pane follows), as the panel's toggle.
                if let Some(ov) = &mut self.visual_mut(self.current.min(n - 1)).overlay {
                    ov.shown = !ov.shown;
                }
            }
            Action::ToggleLens => self.toggle_lens(),
            Action::PinPixel => self.pin_under_cursor(),
            Action::ToolPan => self.tool = super::rail::Tool::Pan,
            Action::ToggleProbe => {
                self.probe.show = !self.probe.show;
            }
            Action::SelectMedia(i) if i < n => {
                self.focus_media(i);
                self.mode = Mode::Single;
            }
            Action::ApplyProfile(k) => self.apply_profile(k),
            Action::NextProfile => self.step_profile(true),
            Action::PrevProfile => self.step_profile(false),
            _ => {}
        }
        ctx.request_repaint();
    }

    pub(super) fn advance_playback(&mut self, ctx: &egui::Context) {
        if !self.playback.playing {
            self.playback.prefetch = None; // pausing abandons any in-flight step
            self.playback.last_tick = None; // resume starts timing afresh
            return;
        }
        // Wall-clock dt (`i.time` is an accurate absolute clock). NOT
        // `i.stable_dt`: egui substitutes a fixed `predicted_dt` (1/60 s) for the
        // real elapsed time on any frame that wasn't preceded by an *immediate*
        // repaint request — which is every paced `request_repaint_after` wake-up,
        // i.e. all of playback when the user isn't providing input. With that,
        // a 25 fps setting was credited only ~17 ms per ~40 ms wake and played at
        // a fraction of the requested rate (input events masked it by making the
        // dts real again — moving the mouse visibly sped playback up).
        let now = ctx.input(|i| i.time);
        let dt = self
            .playback
            .last_tick
            .map_or(0.0, |t| ((now - t) as f32).clamp(0.0, 0.25));
        self.playback.last_tick = Some(now);
        let step = self.step_secs();
        // Playback is render-gated: a step is pre-rendered into `playback.prefetch`,
        // and the timeline only advances once every on-screen pane has that frame
        // ready (`refresh_textures` clears it on commit). While one is in flight,
        // wait — so a slow operator paces playback instead of the counter racing
        // ahead of the image. Keep accumulating real time so the gate's own
        // latency doesn't stretch the frame interval (the next frame is due `step`
        // after this one *fired*, not after it committed), but cap the backlog
        // so a slow operator can't burst several frames when it lands.
        //
        // The cap is what one **presented frame** spans — the time between
        // updates whose frame didn't have to wait (`present_secs`) — plus the
        // step's worth of time carried from the last commit. A step is in
        // flight nearly always (the commit starts the next one,
        // `refresh_textures`), so capping at one step meant one frame per
        // update: asking for more fps than the screen shows could never skip,
        // and every late update just lost time — 120 fps on a 60 Hz screen
        // played at ~50, unsteadily. A step that had to **wait** for its frame
        // keeps the one-step cap, and updates that waited don't feed
        // `present_secs`: a slow render still paces playback instead of being
        // skipped over.
        //
        // The monitor's refresh interval (when winit reports it) seeds the
        // estimate, so skipping is right from the first commit rather than
        // learnt over a dozen updates, and floors it: a presented frame never
        // lasts less than one refresh. It is only a floor — over VNC the
        // server's update rate, not the monitor's, is what the screen shows,
        // and the measurement takes over from there.
        let refresh = ctx
            .input(|i| i.viewport().monitor_refresh_rate)
            .filter(|hz| *hz > 1.0)
            .map(|hz| 1.0 / hz);
        if !self.playback.waited && dt > 0.0 {
            let p = &mut self.playback.present_secs;
            *p = if *p <= 0.0 {
                refresh.unwrap_or(dt)
            } else {
                *p + (dt - *p) / 8.0
            };
            if let Some(r) = refresh {
                *p = p.max(r);
            }
        }
        if self.playback.prefetch.is_some() {
            let cap = if self.playback.waited {
                step
            } else {
                step + self.playback.present_secs
            };
            self.playback.accum = (self.playback.accum + dt).min(cap);
            return;
        }
        // Loop window: a user sub-range, else the whole sequence. When it's the
        // full sequence and the end isn't discovered yet, `hi` is only the
        // frontier — hold there rather than wrapping early. The frontier is the
        // *slowest* on-screen synced sequence's (`playback_limit`), so a newly
        // added, still-discovering pane paces playback instead of being left
        // behind on an older frame while the discovered one races ahead.
        let walk = self.walk();
        if walk.hi <= walk.lo && walk.at_end {
            return;
        }
        self.playback.accum += dt;
        if self.playback.accum < step {
            return;
        }
        // Steps due this update. More than one means the screen can't present
        // as fast as `fps` asks (vsync at the monitor's refresh, a VNC server's
        // update rate): a 150 fps request on a 60 Hz display is due ~2.5 frames
        // per update. Showing one per update played the sequence at the
        // display's rate instead of the one asked for, so jump over the frames
        // the display has no time to show — one commit, never a burst. Only the
        // time of a normal update interval counts (`MAX_SKIP_SECS`): a longer
        // stall (a dragged window, a slow gate) must not leap the playhead.
        let due_secs = self.playback.accum;

        // Fast-forward: advance by `ff` frames per step, skimming the ones in
        // between (they're never staged, and the frontier is discovered by header
        // only — see `ensure_lookahead`). `1` = play every frame.
        let ff = self.playback.stride();
        let f = self.transport_frame();
        let secs = |k: usize| self.nth_step_secs(&walk, f, k);
        let (n, carry) = steps_due(due_secs, secs);
        let owed = |m: usize| (m + 1..=n).map(secs).sum::<f32>();
        let land = |steps: usize| walk.land(f, ff * steps);
        // Several steps due: land on the furthest of them already rendered
        // (`render_ahead` renders the frames the commits have been taking,
        // which jitter around the average). The steps not taken stay owed, so
        // the sequence keeps the asked rate; with none rendered, take them all
        // and wait for that frame as before.
        let ready = |m: usize| matches!(land(m), Land::To(nf) if self.step_ready(ctx, nf));
        let mut steps = n;
        let mut accum = carry;
        match (1..=n).rev().find(|&m| ready(m)) {
            Some(m) => {
                accum += owed(m);
                steps = m;
            }
            // None of the due frames is rendered, but the one a step further
            // is — rendering ahead strides by the *average* steps due, so when
            // fewer than that are due this once, the frame due was never
            // rendered. Hold the current frame one more update (the time stays
            // owed, so this is no slower) and land on the rendered one next,
            // rather than wait on a render the stride was right to skip.
            //
            // Never twice in a row: when the steps due can't reach the
            // rendered frame (at most one is ever due at `MAX_SKIP_SECS` per
            // step or slower), holding again would hold forever.
            None if ready(n + 1) && !self.playback.held => {
                self.playback.accum = due_secs;
                self.playback.held = true;
                return;
            }
            None => {}
        }
        self.playback.accum = accum;
        self.playback.held = false;
        match land(steps) {
            Land::To(nf) => {
                // Pre-render this frame; `refresh_textures` commits it (and
                // applies it to the transport's playhead — `shared_frame`, or the
                // driven pane's own frame when an unsynced pane owns the
                // transport) once all panes are ready. Only that one playhead
                // moves: a pane the transport doesn't drive stays exactly where
                // the user parked it.
                self.playback.prefetch = Some(nf);
                self.playback.prefetch_steps = steps;
                // The steps one presented frame spans: what the display lets
                // a commit cover, whatever this one took. Not the steps taken
                // — never more than the stride already rendered, they would
                // never let it grow — nor the steps due here, which a hold
                // inflates to the stride it held for, keeping a stride once
                // reached (25 fps then showed every other frame for good).
                let per = (self.playback.present_secs * self.play_fps()).max(1.0);
                let avg = &mut self.playback.steps_per_commit;
                *avg += (per - *avg) / 8.0;
            }
            Land::Hold => {}
            Land::Stop => self.playback.playing = false,
        }
    }

    /// Put the current view command line on the system clipboard (shared by the
    /// Ctrl+Shift+C shortcut and the "View command" window's button). Uses egui's
    /// clipboard channel so it goes through eframe's backend on every platform.
    pub(super) fn copy_view_command(&mut self, ctx: &egui::Context) {
        if self.panes.is_empty() {
            return;
        }
        ctx.copy_text(self.view_command());
        self.status.set(t!("status.view_command_copied"));
    }

    // ---- input -----------------------------------------------------------

    pub(super) fn handle_input(&mut self, ctx: &egui::Context) {
        if let Some(action) = self.rebinding {
            // Capture the pressed key together with the modifiers held at that
            // moment, so a chord like Ctrl+Shift+R can be bound (the first Key
            // event that isn't a modifier key is the one).
            // A spare mouse button (middle, side buttons) binds the same way.
            let hit = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    // egui reports the modifier keys themselves as keys
                    // too: wait for the key they are held with.
                    egui::Event::Key {
                        key,
                        pressed: true,
                        modifiers,
                        ..
                    } if !is_modifier_key(*key) => Some((Trigger::Key(*key), *modifiers)),
                    egui::Event::PointerButton {
                        button,
                        pressed: true,
                        modifiers,
                        ..
                    } => Trigger::mouse(*button).map(|t| (t, *modifiers)),
                    _ => None,
                })
            });
            if let Some((k, m)) = hit {
                if k != Trigger::Key(Key::Escape) {
                    // Live immediately; saved with the rest of the config.
                    self.config
                        .keybindings
                        .set(action, Chord::from_modifiers(k, m));
                }
                self.rebinding = None;
            }
            return;
        }

        // While a text field is focused (the Compute pane's Save name, the export
        // name, the zoom / frame fields) the keys that type or edit text belong
        // to it, not the view: `Chord::yields_to_text_edit` holds those back,
        // while Ctrl/Alt shortcuts that mean nothing to a field (Ctrl+R, …)
        // still fire. Asked of the focused widget's *kind* — a focused button
        // or slider doesn't count as typing.
        let typing = ctx.text_edit_focused();
        {
            // Exact modifier match, so `R` and `Ctrl+R` stay distinct. Once
            // per press, so presses queued behind a slow frame aren't merged
            // into one. Collected first (one input lock, nothing allocated on a
            // frame with no shortcut), then applied.
            let fired: Vec<(Action, usize)> = ctx.input(|i| {
                self.config
                    .keybindings
                    .bound()
                    .iter()
                    .filter(|(_, c)| !(typing && c.yields_to_text_edit()))
                    .map(|&(a, c)| (a, c.presses(i)))
                    .filter(|&(_, n)| n > 0)
                    .collect()
            });
            for (action, n) in fired {
                for _ in 0..n {
                    self.apply_action(action, ctx);
                }
            }
        }

        // Escape closes every floating window; with none open, it removes the
        // selected probe (the last left is then selected, so pressing it again
        // removes that one), else the statistics zone and the profile line —
        // unless a text field, a popup or the export crop's selection has it.
        if !typing
            && !self.export.selecting
            && !egui::Popup::is_any_open(ctx)
            && self.probe_menu.is_none()
            && self.probes.renaming.is_none()
            && ctx.input(|i| i.key_pressed(Key::Escape))
            && !self.close_floating()
        {
            match self.probes.selected {
                Some(n) if !self.shape_busy() => self.remove_probe(n),
                _ => self.clear_shapes(),
            }
        }

        // Delete or Backspace removes the selected probe (not while a field
        // or a popup has the key).
        if !typing
            && !egui::Popup::is_any_open(ctx)
            && self.probe_menu.is_none()
            && self.probes.renaming.is_none()
            && ctx.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace))
        {
            if let Some(n) = self.probes.selected {
                self.remove_probe(n);
            }
        }

        // Ctrl+C with the Pipette copies its values (not while a field has
        // the key: it copies its own selection then).
        if !typing
            && self.tool == Tool::Pipette
            && ctx.input(|i| {
                i.events.iter().any(|e| matches!(e, egui::Event::Copy))
                    || (i.modifiers.command && !i.modifiers.shift && i.key_pressed(Key::C))
            })
        {
            self.copy_probe(ctx);
        }

        // Ctrl+Shift+C copies the reopen command line from anywhere, not just via
        // the "View command" window's button. A dedicated combo (rather than plain
        // Ctrl+C) so it never collides with copying selected text in a field.
        if ctx.input(|i| i.modifiers.command && i.modifiers.shift && i.key_pressed(Key::C)) {
            self.copy_view_command(ctx);
        }

        // Tab cycles the view mode (default `ToggleView`), but egui also treats
        // Tab as "focus the next widget". Left alone it parks on the first
        // toolbar button and stays there (drawing a focus ring) and turns
        // further Tabs into focus-hopping instead of view cycling. On any Tab, drop
        // widget focus and absorb egui's pending focus move onto a throwaway id
        // so nothing lands on (or lingers over) a button. Runs unconditionally
        // so tabbing out of a text field can't re-trap us on a button.
        if ctx.input(|i| i.key_pressed(Key::Tab)) {
            ctx.memory_mut(|m| {
                m.stop_text_input();
                m.interested_in_focus(
                    Id::unique("cim_tab_focus_sink"),
                    egui::LayerId::background(),
                );
            });
        }

        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if !dropped.is_empty() {
            self.open_paths(dropped, ctx);
        }
    }
}

/// A modifier key pressed on its own (egui reports them as keys too): never a
/// shortcut's key.
fn is_modifier_key(k: Key) -> bool {
    matches!(
        k,
        Key::ShiftLeft
            | Key::ShiftRight
            | Key::ControlLeft
            | Key::ControlRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

/// The loop window a playback step walks, and how: `[lo, hi]` (`full` = the
/// whole sequence, whose `hi` is only the frontier until `at_end`).
pub(super) struct Walk {
    pub(super) lo: usize,
    pub(super) hi: usize,
    pub(super) full: bool,
    pub(super) at_end: bool,
    pub(super) looping: bool,
    pub(super) reverse: bool,
    /// The only frames to land on (the DAI filter's); `None` = every frame.
    pub(super) pass: Option<Arc<dai_filter::Pass>>,
}

impl Walk {
    /// Where a stride of `s` frames from `f` lands. One definition for
    /// `advance_playback` and the frames prefetched / rendered ahead of it
    /// (`upcoming`), so they never disagree.
    pub(super) fn land(&self, f: usize, s: usize) -> Land {
        let Walk {
            lo,
            hi,
            full,
            at_end,
            looping,
            reverse,
            ref pass,
        } = *self;
        if let Some(pass) = pass {
            return self.land_in(pass.within(lo, hi), f, s);
        }
        if reverse {
            return if f > hi {
                Land::To(hi) // jump into the window
            } else if f >= lo + s {
                Land::To(f - s)
            } else if f > lo {
                Land::To(lo) // the start is always a real boundary
            } else if looping {
                // Wrap to the window end — while the end is undiscovered, the
                // frontier, which is known.
                Land::To(hi)
            } else {
                Land::Stop
            };
        }
        if f < lo {
            Land::To(lo) // jump into the window
        } else if f + s <= hi {
            Land::To(f + s) // a full stride fits inside the discovered window
        } else if f < hi && (!full || at_end) {
            // The stride would overshoot, but the window end is a *real*
            // boundary (a sub-range, or the true end of a fully-discovered
            // sequence): take the final short stride onto it.
            Land::To(hi)
        } else if full && !at_end {
            // The stride would run past the still-undiscovered frontier.
            // Hold rather than clamp onto it — clamping would land on (and
            // decode) every frontier frame one at a time and defeat the
            // stride. `ensure_lookahead` keeps probing the frontier `s`
            // ahead (headers only), so once `f + s` is discovered the
            // full-stride branch above fires.
            Land::Hold
        } else if looping {
            Land::To(lo) // wrap to the window start
        } else {
            Land::Stop // stop on the last frame of the window
        }
    }

    /// [`Self::land`] when only the frames `pass` (those within the window)
    /// can be landed on: the same rules over that list, a stride of `s` being
    /// the `s`-th of them past `f`, wherever `f` is.
    fn land_in(&self, pass: &[usize], f: usize, s: usize) -> Land {
        let open = self.full && !self.at_end; // `hi` is only the frontier
        let (Some(&first), Some(&last)) = (pass.first(), pass.last()) else {
            return if open && !self.reverse {
                Land::Hold // one may be discovered yet
            } else {
                Land::Stop
            };
        };
        if self.reverse {
            let before = pass.partition_point(|&p| p < f);
            return if f > self.hi {
                Land::To(last)
            } else if before > 0 {
                Land::To(pass[before.saturating_sub(s)])
            } else if self.looping {
                Land::To(last)
            } else {
                Land::Stop
            };
        }
        let upto = pass.partition_point(|&p| p <= f);
        if f < self.lo {
            Land::To(first)
        } else if let Some(&p) = pass.get(upto + s - 1) {
            Land::To(p)
        } else if open {
            Land::Hold
        } else if upto < pass.len() {
            Land::To(last)
        } else if self.looping {
            Land::To(first)
        } else {
            Land::Stop
        }
    }
}

/// Where a playback step lands (`advance_playback`).
#[derive(Debug, PartialEq)]
pub(super) enum Land {
    To(usize),
    /// Hold at the still-undiscovered frontier.
    Hold,
    /// The window's end, not looping: playback stops.
    Stop,
}

/// How many playback steps are due after `accum` seconds have accumulated (at
/// least the first's), the `k`-th lasting `secs(k)`, and the time carried into the
/// next interval. The overshoot is carried (else per-frame lateness — the wake
/// landing a few ms past due — compounds into a rate error) but capped at one
/// step, and only `MAX_SKIP_SECS` of backlog counts, so a stall can't leap the
/// playhead.
fn steps_due(accum: f32, secs: impl Fn(usize) -> f32) -> (usize, f32) {
    let first = secs(1);
    let mut left = accum.min(first.max(MAX_SKIP_SECS)) - first;
    let mut n = 1;
    loop {
        // (A hair short is due: the sum of the steps is rounded.)
        let next = secs(n + 1);
        if left < next * 0.999 {
            return (n, left.clamp(0.0, first));
        }
        left -= next;
        n += 1;
    }
}

/// The least a recorded step lasts: frames with one time follow at once.
const MIN_STEP_SECS: f32 = 1e-3;

impl CimApp {
    /// How playback steps along the timeline the transport drives.
    pub(super) fn walk(&self) -> Walk {
        let (tl, at_end) = self.playback_limit();
        let (lo, hi) = self.loop_bounds(tl);
        Walk {
            lo,
            hi,
            full: self.loop_to_end(),
            at_end,
            looping: self.playback.loop_playback,
            reverse: self.playback.reverse,
            pass: self.timeline_pass(),
        }
    }

    /// The clock of the media the transport drives, while playback follows it
    /// (the frame bar's **Recorded** toggle).
    pub(super) fn recorded_clock(&self) -> Option<&Arc<crate::timeline::Clock>> {
        let p = self.panes.get(self.transport())?;
        self.times.clock(p.id).filter(|_| self.times.recorded)
    }

    /// The steps a second playback usually takes: the fps set, or the rate the
    /// frames were recorded at.
    pub(super) fn play_fps(&self) -> f32 {
        match self.recorded_clock() {
            Some(c) => {
                let secs = c.interval as f64 / 1e9 * self.playback.stride() as f64;
                (1.0 / secs).min(1.0 / MIN_STEP_SECS as f64) as f32
            }
            None => self.playback.fps.max(0.1),
        }
    }

    /// How long the frame shown, or the one about to be, stays before the next.
    pub(super) fn step_secs(&self) -> f32 {
        if self.recorded_clock().is_none() {
            return 1.0 / self.play_fps();
        }
        let from = self.playback.prefetch.unwrap_or(self.transport_frame());
        self.nth_step_secs(&self.walk(), from, 1)
    }

    /// How long the `k`-th step from position `f` lasts. Recorded, it is the time
    /// between its two frames — the usual one where they don't follow each other
    /// (back to the loop's start, over what the DAI filter keeps out).
    fn nth_step_secs(&self, walk: &Walk, f: usize, k: usize) -> f32 {
        let usual = 1.0 / self.play_fps();
        let Some(clock) = self.recorded_clock() else {
            return usual;
        };
        let ff = self.playback.stride();
        let at = |m: usize| match m {
            0 => Some(f),
            _ => match walk.land(f, ff * m) {
                Land::To(g) => Some(g),
                _ => None,
            },
        };
        match (at(k - 1), at(k)) {
            (Some(a), Some(b)) if (b < a) == walk.reverse && a.abs_diff(b) <= ff => {
                (clock.between(a, b) as f32).max(MIN_STEP_SECS)
            }
            _ => usual,
        }
    }

    /// Show or hide every UI bar (`Action::ToggleChrome`). Hiding also puts
    /// an image-only fullscreen window over this one, its images on the very
    /// pixels they had (`overlay::Overlay`); showing takes it down.
    pub(super) fn toggle_chrome(&mut self, ctx: &egui::Context) {
        self.show_chrome = !self.show_chrome;
        self.toggle_overlay(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A request faster than the display presents skips frames so the sequence
    /// plays at the asked rate: 150 fps on 60 Hz updates averages 2.5 a frame.
    #[test]
    fn playback_keeps_the_requested_rate_on_a_slower_display() {
        let (step, dt) = (1.0 / 150.0, 1.0 / 60.0);
        let (mut accum, mut frames) = (0.0f32, 0);
        for _ in 0..600 {
            accum += dt;
            if accum >= step {
                let (n, carry) = steps_due(accum, |_| step);
                frames += n;
                accum = carry;
            }
        }
        // 10 s of updates → ~1500 frames.
        assert!((1490..=1510).contains(&frames), "{frames}");
    }

    /// Forward, a stride stops on a real end and wraps from it, and holds at
    /// an undiscovered frontier; backward it mirrors that from the start.
    #[test]
    fn a_stride_walks_the_window_both_ways() {
        let w = |reverse, at_end| Walk {
            lo: 2,
            hi: 20,
            full: false,
            at_end,
            looping: true,
            reverse,
            pass: None,
        };
        let fwd = w(false, true);
        assert_eq!(fwd.land(0, 5), Land::To(2)); // into the window
        assert_eq!(fwd.land(10, 5), Land::To(15));
        assert_eq!(fwd.land(18, 5), Land::To(20)); // short stride onto the end
        assert_eq!(fwd.land(20, 5), Land::To(2)); // wrap
        let back = w(true, true);
        assert_eq!(back.land(30, 5), Land::To(20)); // into the window
        assert_eq!(back.land(15, 5), Land::To(10));
        assert_eq!(back.land(4, 5), Land::To(2)); // short stride onto the start
        assert_eq!(back.land(2, 5), Land::To(20)); // wrap
        let stop = Walk {
            looping: false,
            ..w(true, true)
        };
        assert_eq!(stop.land(2, 1), Land::Stop);
        // The whole sequence, its end not found yet: forward holds at the
        // frontier, backward wraps onto it (it is known).
        let open = |reverse| Walk {
            lo: 0,
            full: true,
            ..w(reverse, false)
        };
        assert_eq!(open(false).land(18, 5), Land::Hold);
        assert_eq!(open(true).land(0, 5), Land::To(20));
    }

    /// Filtered, a stride counts the passing frames only, under the same rules
    /// at the window's ends and the frontier.
    #[test]
    fn a_filtered_stride_lands_on_passing_frames_only() {
        let w = |frames: &[usize], reverse, at_end, looping| Walk {
            lo: 2,
            hi: 20,
            full: true,
            at_end,
            looping,
            reverse,
            pass: Some(Arc::new(dai_filter::Pass {
                frames: frames.to_vec(),
                runs: Vec::new(),
            })),
        };
        let pass = [0, 4, 5, 6, 12, 18, 25]; // 0 and 25 are out of the window
        let fwd = w(&pass, false, true, true);
        assert_eq!(fwd.land(0, 3), Land::To(4)); // into the window
        assert_eq!(fwd.land(4, 1), Land::To(5));
        assert_eq!(fwd.land(6, 1), Land::To(12)); // over the gap
        assert_eq!(fwd.land(8, 1), Land::To(12)); // from a frame kept out
        assert_eq!(fwd.land(4, 3), Land::To(12));
        assert_eq!(fwd.land(12, 5), Land::To(18)); // short stride onto the last
        assert_eq!(fwd.land(18, 1), Land::To(4)); // wrap
        assert_eq!(w(&pass, false, true, false).land(18, 1), Land::Stop);
        let back = w(&pass, true, true, true);
        assert_eq!(back.land(30, 1), Land::To(18)); // into the window
        assert_eq!(back.land(12, 1), Land::To(6));
        assert_eq!(back.land(9, 2), Land::To(5));
        assert_eq!(back.land(5, 4), Land::To(4)); // short stride onto the first
        assert_eq!(back.land(4, 1), Land::To(18)); // wrap
        assert_eq!(w(&pass, true, true, false).land(4, 1), Land::Stop);
        // The end not found yet: the last known one is no end.
        assert_eq!(w(&pass, false, false, true).land(18, 1), Land::Hold);
        // None passes: nowhere to go, unless one may still be discovered.
        assert_eq!(w(&[], false, true, true).land(5, 1), Land::Stop);
        assert_eq!(w(&[], true, true, true).land(5, 1), Land::Stop);
        assert_eq!(w(&[], false, false, true).land(5, 1), Land::Hold);
    }

    /// Steps of their own lengths: as many as fit, the rest carried.
    #[test]
    fn recorded_steps_each_take_their_time() {
        let secs = |k: usize| [0.02, 0.02, 0.06, 0.02][k - 1];
        assert_eq!(steps_due(0.03, secs).0, 1);
        let (n, carry) = steps_due(0.05, secs);
        assert_eq!(n, 2);
        assert!((carry - 0.01).abs() < 1e-6);
        // A long pause is waited out: nothing is skipped after it.
        assert_eq!(
            steps_due(3.0, |k| if k == 1 { 3.0 } else { 0.02 }),
            (1, 0.0)
        );
    }

    /// A display that keeps up still steps one frame at a time, and a stall
    /// skips at most `MAX_SKIP_SECS` worth.
    #[test]
    fn playback_steps_singly_when_on_time_and_caps_a_stall() {
        assert_eq!(steps_due(1.0 / 25.0 + 0.001, |_| 1.0 / 25.0).0, 1);
        let (n, carry) = steps_due(5.0, |_| 0.01);
        assert_eq!(n, (MAX_SKIP_SECS / 0.01).round() as usize);
        assert!(carry <= 0.01);
        // Slower than the skip window: a single step, as before.
        assert_eq!(steps_due(0.3, |_| 0.2), (1, 0.0));
    }
}
