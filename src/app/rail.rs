//! The tool rail: a vertical strip of painted icons on the left edge, hidden
//! until the pointer goes there. Its first group picks what a **left-drag** on
//! an image does ([`Tool`]); the others open the windows that work on the media.
//!
//! Like the other bars it floats over the images, which never move, and hides
//! with them (`Action::ToggleChrome`). Hidden, it leaves a small tab on the
//! edge, which shows the picked tool when that isn't Pan.

use super::*;

/// What a left-drag on an image does. The right-drag gestures draw a zone or a
/// line whatever the tool.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(super) enum Tool {
    #[default]
    Pan,
    /// Draw the statistics zone (as a right-drag does).
    Zone,
    /// Draw the intensity-profile line (as a Shift + right-drag does).
    Line,
    /// Read a pixel, or a square round it: a click pins it as the zone
    /// (`pipette.rs`).
    Pipette,
}

impl Tool {
    fn icon(self) -> RailIcon {
        match self {
            Tool::Pan => RailIcon::Pan,
            Tool::Zone => RailIcon::Zone,
            Tool::Line => RailIcon::Line,
            Tool::Pipette => RailIcon::Pipette,
        }
    }
}

/// The rail's show / hide state ([`Rail::update`]).
#[derive(Default)]
pub(super) struct Rail {
    open: bool,
    /// Its height, as last drawn (it has one button less without DAI).
    height: f32,
}

/// How near the left edge the pointer opens the rail.
const EDGE_W: f32 = 10.0;
/// How long it takes to slide away. It appears at once.
const SLIDE_SECS: f32 = 0.14;
const BUTTON: Vec2 = Vec2::new(40.0, 36.0);
const PAD: f32 = 4.0;
const RAIL_W: f32 = BUTTON.x + 2.0 * PAD;
const TAB_H: f32 = 44.0;

impl Rail {
    /// Open it the moment the pointer is on the opening `edge`, and hide it
    /// the moment it is neither there nor `over` the rail. A `pressed` button
    /// is a drag going on: it neither opens the rail nor closes it.
    fn update(&mut self, edge: bool, over: bool, pressed: bool) {
        if self.open {
            self.open = edge || over || pressed;
        } else {
            self.open = edge && !pressed;
        }
    }
}

#[derive(Clone, Copy)]
enum RailIcon {
    Pan,
    Zone,
    Line,
    Pipette,
    Transform,
    Compute,
    Measure,
    Lens,
    Dai,
    Layers,
    /// The Agent panel: a speech box.
    Agent,
    Export,
    ViewCmd,
    Pin,
    /// The tab of the hidden rail.
    Open,
}

impl RailIcon {
    /// The icon's strokes, in a 20 x 20 box.
    fn strokes(self) -> &'static [&'static [(f32, f32)]] {
        match self {
            RailIcon::Pan => &[
                &[(10.0, 2.5), (10.0, 17.5)],
                &[(2.5, 10.0), (17.5, 10.0)],
                &[(7.5, 5.0), (10.0, 2.5), (12.5, 5.0)],
                &[(7.5, 15.0), (10.0, 17.5), (12.5, 15.0)],
                &[(5.0, 7.5), (2.5, 10.0), (5.0, 12.5)],
                &[(15.0, 7.5), (17.5, 10.0), (15.0, 12.5)],
            ],
            RailIcon::Zone => &[
                &[
                    (3.0, 3.0),
                    (17.0, 3.0),
                    (17.0, 17.0),
                    (3.0, 17.0),
                    (3.0, 3.0),
                ],
                &[(7.0, 14.0), (7.0, 11.0)],
                &[(10.0, 14.0), (10.0, 6.5)],
                &[(13.0, 14.0), (13.0, 9.0)],
            ],
            // Its two end handles are circles (`paint`).
            RailIcon::Line => &[&[(6.0, 14.0), (14.0, 6.0)]],
            // A crosshair round one pixel, as the pinned probe is drawn.
            RailIcon::Pipette => &[
                &[(10.0, 2.5), (10.0, 7.0)],
                &[(10.0, 13.0), (10.0, 17.5)],
                &[(2.5, 10.0), (7.0, 10.0)],
                &[(13.0, 10.0), (17.5, 10.0)],
                &[
                    (8.5, 8.5),
                    (11.5, 8.5),
                    (11.5, 11.5),
                    (8.5, 11.5),
                    (8.5, 8.5),
                ],
            ],
            RailIcon::Transform => &[
                &[(2.5, 6.5), (11.0, 6.5)],
                &[(15.0, 6.5), (17.5, 6.5)],
                &[
                    (11.0, 4.5),
                    (15.0, 4.5),
                    (15.0, 8.5),
                    (11.0, 8.5),
                    (11.0, 4.5),
                ],
                &[(2.5, 13.5), (5.0, 13.5)],
                &[(9.0, 13.5), (17.5, 13.5)],
                &[
                    (5.0, 11.5),
                    (9.0, 11.5),
                    (9.0, 15.5),
                    (5.0, 15.5),
                    (5.0, 11.5),
                ],
            ],
            RailIcon::Compute => &[
                &[(3.0, 6.0), (9.0, 6.0)],
                &[(6.0, 3.0), (6.0, 9.0)],
                &[(11.5, 6.0), (17.0, 6.0)],
                &[(4.0, 12.0), (8.0, 16.0)],
                &[(8.0, 12.0), (4.0, 16.0)],
                &[(11.5, 12.5), (17.0, 12.5)],
                &[(11.5, 15.5), (17.0, 15.5)],
            ],
            RailIcon::Measure => &[
                &[(3.0, 3.0), (3.0, 17.0), (17.0, 17.0)],
                &[(5.5, 13.0), (8.5, 9.0), (11.5, 11.5), (16.0, 5.5)],
            ],
            // Its glass is a circle (`paint`).
            RailIcon::Lens => &[&[(12.5, 12.5), (17.0, 17.0)]],
            RailIcon::Dai => &[
                &[
                    (3.0, 4.0),
                    (17.0, 4.0),
                    (17.0, 16.0),
                    (3.0, 16.0),
                    (3.0, 4.0),
                ],
                &[(3.0, 8.0), (17.0, 8.0)],
                &[(3.0, 12.0), (17.0, 12.0)],
                &[(8.0, 4.0), (8.0, 16.0)],
            ],
            // Two sheets, one over the other: whatever kind of marks they hold.
            RailIcon::Layers => &[
                &[
                    (10.0, 4.0),
                    (17.5, 8.0),
                    (10.0, 12.0),
                    (2.5, 8.0),
                    (10.0, 4.0),
                ],
                &[(2.5, 12.0), (10.0, 16.0), (17.5, 12.0)],
            ],
            RailIcon::Export => &[
                &[(10.0, 12.5), (10.0, 3.0)],
                &[(6.5, 6.5), (10.0, 3.0), (13.5, 6.5)],
                &[(3.5, 11.5), (3.5, 16.5), (16.5, 16.5), (16.5, 11.5)],
            ],
            // A speech box, its tail at the bottom-left.
            RailIcon::Agent => &[&[
                (3.0, 4.0),
                (17.0, 4.0),
                (17.0, 13.0),
                (9.0, 13.0),
                (5.0, 16.5),
                (6.0, 13.0),
                (3.0, 13.0),
                (3.0, 4.0),
            ]],
            RailIcon::ViewCmd => &[
                &[
                    (2.5, 4.0),
                    (17.5, 4.0),
                    (17.5, 16.0),
                    (2.5, 16.0),
                    (2.5, 4.0),
                ],
                &[(5.5, 7.5), (8.0, 10.0), (5.5, 12.5)],
                &[(10.0, 12.5), (14.0, 12.5)],
            ],
            // Painted by `paint_pin`.
            RailIcon::Pin => &[],
            RailIcon::Open => &[&[(8.0, 6.0), (12.0, 10.0), (8.0, 14.0)]],
        }
    }

    /// The icon at `center`; `on`: its button is (the pin is drawn pushed in).
    fn paint(self, painter: &egui::Painter, center: Pos2, ink: Color32, on: bool) {
        if matches!(self, RailIcon::Pin) {
            // The DAI window's pin, a little lower: its needle makes it tall.
            return paint_pin(painter, center + Vec2::new(0.0, 1.0), on, ink);
        }
        let at = |(x, y): (f32, f32)| center + Vec2::new(x - 10.0, y - 10.0);
        let stroke = Stroke::new(1.5_f32, ink);
        for line in self.strokes() {
            let pts = line.iter().map(|p| at(*p)).collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        if matches!(self, RailIcon::Line) {
            for p in [(4.5, 15.5), (15.5, 4.5)] {
                painter.circle_stroke(at(p), 2.0, stroke);
            }
        }
        if matches!(self, RailIcon::Lens) {
            painter.circle_stroke(at((8.5, 8.5)), 5.5, stroke);
        }
    }
}

/// One rail button: on, it fills with the accent like a toolbar toggle. Its
/// name and `hint` show at its right.
fn rail_button(ui: &mut egui::Ui, icon: RailIcon, on: bool, name: &str, hint: &str) -> bool {
    let (rect, resp) = ui.allocate_exact_size(BUTTON, Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), on, name));
    let (fill, ink) = match (on, resp.hovered() || resp.has_focus()) {
        (true, _) => (ACCENT, TEXT_BUTTON_ACTIVE),
        (false, true) => (BUTTON_HOVER_FILL, TEXT_BUTTON_HOVER),
        (false, false) => (Color32::TRANSPARENT, TEXT_BUTTON),
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    icon.paint(ui.painter(), rect.center(), ink, on);
    let mut tip = egui::Tooltip::for_enabled(&resp).gap(PAD + 4.0);
    tip.popup = tip.popup.align(egui::RectAlign::RIGHT_START);
    tip.show(|ui| {
        ui.label(name);
        if !hint.is_empty() {
            ui.weak(hint);
        }
    });
    resp.clicked()
}

/// The hairline between two groups of buttons.
fn group_gap(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(BUTTON.x, 2.0 * PAD + 1.0), Sense::hover());
    let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
    ui.painter().hline(rect.x_range(), rect.center().y, stroke);
}

impl CimApp {
    /// Show or hide the rail for the pointer, and draw it, or its tab. Drawn
    /// after the bars, whose heights keep it between the pane headers and
    /// footers.
    pub(super) fn draw_rail(&mut self, ctx: &egui::Context) {
        let mut screen = ctx.content_rect();
        // Beside a window docked on the left, at the panes' left edge.
        screen.min.x += (self.last_area.min.x - self.full_area.min.x).max(0.0);
        let top = screen.top() + self.toolbar_h + HEADER_H;
        let bottom = screen.bottom() - self.framebar_h - FOOTER_H;
        let height = self.rail.height;
        // Centred on the window, not between the bars: the frame bar coming or
        // going must not move it. Only a window too low for that shifts it.
        let middle = screen.center().y;
        let y = (middle - height / 2.0).min(bottom - height).max(top);

        let rail_id = egui::Id::unique("tool_rail");
        let tab_id = egui::Id::unique("tool_rail_tab");
        let tab_w = if self.tool == Tool::Pan { 12.0 } else { 28.0 };
        let tab = Rect::from_min_size(
            Pos2::new(screen.left(), middle - TAB_H / 2.0),
            Vec2::new(tab_w, TAB_H),
        );

        // Only over the images or the rail itself: a window lying over the
        // edge keeps the pointer.
        let (pos, pressed) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.any_down()));
        let free = pos.filter(|p| {
            ctx.layer_id_at(*p).is_none_or(|l| {
                l.order == egui::Order::Background || l.id == rail_id || l.id == tab_id
            })
        });
        let edge = free.is_some_and(|p| {
            tab.contains(p) || (p.x <= screen.left() + EDGE_W && (top..=bottom).contains(&p.y))
        });
        let shown = Rect::from_min_size(Pos2::new(screen.left(), y), Vec2::new(RAIL_W, height));
        let over = free.is_some_and(|p| shown.contains(p));
        self.rail.update(edge, over, pressed);

        let open = self.rail.open || self.config.rail_pinned;
        // In at once, away with a slide.
        let slide = ctx.animate_bool_with_time_and_easing(
            rail_id.with("slide"),
            open,
            if open { 0.0 } else { SLIDE_SECS },
            egui::emath::easing::cubic_out,
        );
        if slide < 1.0 {
            self.draw_rail_tab(ctx, tab_id, tab);
        }
        if slide <= 0.0 {
            return;
        }
        let x = screen.left() - (1.0 - slide) * (RAIL_W + 1.0);
        let area = egui::Area::new(rail_id)
            .fade_in(false)
            .constrain(false)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::NONE
                    .fill(BAR_FILL)
                    .stroke(Stroke::new(1.0_f32, CHROME_BORDER))
                    .inner_margin(PAD)
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing = Vec2::ZERO;
                        ui.vertical(|ui| self.rail_buttons(ui));
                    });
            });
        let h = area.response.rect.height();
        if (h - self.rail.height).abs() > 0.5 {
            self.rail.height = h;
            ctx.request_repaint(); // centred on its real height
        }
    }

    /// The tab the hidden rail leaves on the edge: an arrow, or the picked
    /// tool's icon, since a left-drag doesn't pan then.
    fn draw_rail_tab(&mut self, ctx: &egui::Context, id: egui::Id, tab: Rect) {
        egui::Area::new(id)
            .fade_in(false)
            .constrain(false)
            .fixed_pos(tab.min)
            .show(ctx, |ui| {
                let (rect, resp) = ui.allocate_exact_size(tab.size(), Sense::click());
                let (icon, fill, ink) = match self.tool {
                    Tool::Pan => (RailIcon::Open, BAR_FILL, TEXT_BUTTON),
                    t => (t.icon(), ACCENT, TEXT_BUTTON_ACTIVE),
                };
                ui.painter().rect(
                    rect,
                    0.0,
                    fill,
                    Stroke::new(1.0_f32, CHROME_BORDER),
                    egui::StrokeKind::Inside,
                );
                icon.paint(ui.painter(), rect.center(), ink, false);
                if resp.clicked() {
                    self.rail.open = true;
                }
            });
    }

    fn rail_buttons(&mut self, ui: &mut egui::Ui) {
        for (tool, name, hint) in [
            (
                Tool::Pan,
                t!("rail.pan"),
                self.hover_for(Action::ToolPan, &t!("rail.pan_hover"))
                    .into(),
            ),
            (Tool::Zone, t!("rail.zone"), t!("rail.zone_hover")),
            (Tool::Line, t!("rail.line"), t!("rail.line_hover")),
            (
                Tool::Pipette,
                t!("rail.pipette"),
                self.hover_for(Action::PinPixel, &t!("rail.pipette_hover"))
                    .into(),
            ),
        ] {
            if rail_button(ui, tool.icon(), self.tool == tool, &name, &hint) {
                self.tool = tool;
            }
        }

        group_gap(ui);
        let hint = self.hover_for(Action::ToggleVis, &t!("rail.transformations_hover"));
        let name = t!("rail.transformations");
        if rail_button(ui, RailIcon::Transform, self.show_transform, &name, &hint) {
            self.show_transform = !self.show_transform;
        }
        let hint = self.hover_for(Action::OpenCompute, &t!("rail.compute_hover"));
        if rail_button(ui, RailIcon::Compute, false, &t!("rail.compute"), &hint) {
            self.deferred.push(Deferred::CreateCompute);
        }
        let name = t!("rail.measure");
        let hint = self.hover_for(Action::ToggleProbe, &t!("rail.measure_hover"));
        if rail_button(ui, RailIcon::Measure, self.probe.show, &name, &hint) {
            self.probe.show = !self.probe.show;
        }
        let hint = self.hover_for(Action::ToggleLens, &t!("rail.lens_hover"));
        if rail_button(
            ui,
            RailIcon::Lens,
            self.lens.is_some(),
            &t!("rail.lens"),
            &hint,
        ) {
            self.toggle_lens();
        }
        // Only offered once some media has DAI beside it.
        if self.any_dai() {
            let hint = self.hover_for(Action::ToggleDai, &t!("rail.dai_hover"));
            if rail_button(
                ui,
                RailIcon::Dai,
                self.dai_panel.show,
                &t!("rail.dai"),
                &hint,
            ) {
                self.dai_panel.show = !self.dai_panel.show;
            }
        }
        // Always, with media open: the panel is where a layer is added.
        if !self.panes.is_empty() {
            let name = t!("rail.layers");
            let hint = self.hover_for(Action::ToggleLayers, &t!("rail.layers_hover"));
            if rail_button(ui, RailIcon::Layers, self.show_layers, &name, &hint) {
                self.show_layers = !self.show_layers;
            }
        }
        // While an agent is connected: the chats with it.
        if self.agent_connected() {
            let name = t!("rail.agent");
            let hint = self.hover_for(Action::ToggleAgent, &t!("rail.agent_hover"));
            if rail_button(ui, RailIcon::Agent, self.chats.show, &name, &hint) {
                self.chats.show = !self.chats.show;
            }
        }

        group_gap(ui);
        let hint = self.hover_for(Action::ToggleExport, &t!("rail.export_hover"));
        let name = t!("rail.export");
        if rail_button(ui, RailIcon::Export, self.export.show, &name, &hint) {
            self.toggle_export();
        }
        let hint = self.hover_for(Action::ToggleViewCmd, &t!("rail.view_cmd_hover"));
        let name = t!("rail.view_cmd");
        if rail_button(ui, RailIcon::ViewCmd, self.show_viewcmd, &name, &hint) {
            self.show_viewcmd = !self.show_viewcmd;
        }

        group_gap(ui);
        let (name, hint) = (t!("rail.pin"), t!("rail.pin_hover"));
        if rail_button(ui, RailIcon::Pin, self.config.rail_pinned, &name, &hint) {
            self.config.rail_pinned = !self.config.rail_pinned;
        }
    }

    /// Where the left-drag that just started on a pane (`resp`) was pressed,
    /// when the picked tool draws with it. Ctrl and Alt keep their own drags.
    pub(super) fn tool_drag_start(
        &self,
        ctx: &egui::Context,
        resp: &egui::Response,
    ) -> Option<Pos2> {
        // The Pipette pins with a click and leaves the drag to the pan.
        if matches!(self.tool, Tool::Pan | Tool::Pipette)
            || self.export.selecting
            || !resp.drag_started_by(PointerButton::Primary)
        {
            return None;
        }
        ctx.input(|i| {
            let m = i.modifiers;
            i.pointer.press_origin().filter(|_| !m.ctrl && !m.alt)
        })
    }

    /// A left-drag is drawing a zone or a line: it doesn't pan.
    pub(super) fn tool_drawing(&self) -> bool {
        let left = PointerButton::Primary;
        self.tool_start.is_some()
            || (self.region_sel.pane.is_some() && self.region_sel.button == left)
            || (self.line_sel.grab.is_some() && self.line_sel.button == left)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// It opens as soon as the pointer is on the edge, stays while the
    /// pointer is on it or on the rail, and hides as soon as it left.
    #[test]
    fn it_opens_at_the_edge_and_hides_when_the_pointer_left() {
        let mut r = Rail::default();
        r.update(true, false, false);
        assert!(r.open);
        r.update(false, true, false);
        assert!(r.open);
        r.update(false, false, false);
        assert!(!r.open);
    }

    /// A drag that reaches the edge (a pan, a zone) doesn't open it.
    #[test]
    fn a_drag_to_the_edge_does_not_open_it() {
        let mut r = Rail::default();
        r.update(true, false, true);
        assert!(!r.open);
        r.update(true, false, false);
        r.update(false, false, true);
        assert!(r.open, "nor does it close it");
    }
}
