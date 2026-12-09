//! The **Histogram** section at the bottom of the Transformations panel and
//! the **LUT editor** docked beside it (§9). Both draw the pane's level
//! histogram (`crate::histo`) with its tone curve over it and edit the very
//! same curve live (`ToneOptions::curve`, §7): drag a point, left-click to add
//! one, right-click to remove one. The editor adds presets, an x-range choice,
//! the 8-bit output histogram and a points table.
//!
//! Everything is custom-painted: a filled histogram is a mesh of one quad per
//! pixel column (egui only fills convex polygons), the output ramp a mesh with
//! per-vertex grey levels, one quad per curve segment.

use std::sync::Arc;

use egui::epaint::Mesh;

use crate::app::plot_zoom::PlotZoom;
use crate::app::*;
use crate::curve::{LEVEL_MAX, MAX_POINTS};
use crate::histo::{self, fmt_value, value_to_x, x_to_value, Axis, LevelHist, Preset};

pub(super) const BG: Color32 = Color32::from_rgb(0x1b, 0x1b, 0x1b);
pub(super) const GRID: Color32 = Color32::from_rgb(0x2c, 0x2c, 0x2c);
/// `rgba(214,214,214,.20)`, premultiplied.
const FILL: Color32 = Color32::from_rgba_premultiplied(43, 43, 43, 51);
/// `#d6d6d6` at ~85 %, premultiplied.
const OUTLINE: Color32 = Color32::from_rgba_premultiplied(182, 182, 182, 217);
const ACCENT: Color32 = Color32::from_rgb(0x4e, 0xa1, 0xff);
pub(super) const PRESSED_FILL: Color32 = Color32::from_rgb(0x24, 0x36, 0x4f);
const PRESSED_BORDER: Color32 = Color32::from_rgb(0x2f, 0x5f, 0x9e);
const PEAK: Color32 = Color32::from_rgb(0xf0, 0xb4, 0x29);
const CLIPPED: Color32 = Color32::from_rgb(0xff, 0x8a, 0x5c);
/// `rgba(0,0,0,.5)`.
const DIM: Color32 = Color32::from_rgba_premultiplied(0, 0, 0, 128);
pub(crate) const MUTED: Color32 = Color32::from_rgb(0x9a, 0x9a, 0x9a);
/// The hover cursor: white at 35 %.
/// The histogram's marker for the pixel under the cursor (the line profile's
/// hover green).
const CURSOR_LEVEL: Color32 = crate::app::LINE_HOVER_COL;
pub(super) const CURSOR: Color32 = Color32::from_rgba_premultiplied(89, 89, 89, 89);
const CHIP_BG: Color32 = Color32::from_rgb(0x26, 0x26, 0x26);
const CHIP_BORDER: Color32 = Color32::from_rgb(0x3a, 0x3a, 0x3a);
const ROW_SELECTED: Color32 = Color32::from_rgb(0x22, 0x2f, 0x42);

/// The panel's plot height and the output ramp under it.
pub(super) const PANEL_PLOT_H: f32 = 150.0;
const RAMP_H: f32 = 10.0;
/// Space between the Histogram header row and the panel's plot.
const PANEL_PLOT_TOP_PAD: f32 = 8.0;
/// The editor's width (an `Area`, so exactly this wide) and its plots.
const EDITOR_W: f32 = 684.0;
const BIG_PLOT_H: f32 = 280.0;
const OUT_PLOT_H: f32 = 104.0;
/// The points table's width (the output histogram takes the rest of the row).
const TABLE_W: f32 = 290.0;
/// Room for the big plot's level labels (left) and value labels (below).
const Y_LABELS_W: f32 = 30.0;
const X_LABELS_H: f32 = 18.0;
/// Headroom above the big plot, so the curve and handles at level 255 and
/// the peak marker aren't cut by the edge.
const BIG_TOP_PAD: f32 = 8.0;

/// The x range of the LUT editor's plot.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum XRange {
    /// The frame's extent (widened to the curve's ends) — the panel's axis.
    #[default]
    Data,
    /// The curve's black…white window.
    Clip,
}

/// State the panel's histogram and the LUT editor share, on `CimApp`.
#[derive(Default)]
pub(crate) struct LutState {
    /// The selected curve point (last clicked / dragged on either plot or the
    /// table): `(pane id, index)`.
    selected: Option<(u64, usize)>,
    /// The last hovered readout: `(pane id, value, level)`.
    readout: Option<(u64, f32, Option<u8>)>,
    /// The editor's x range.
    x_range: XRange,
}

/// One pane's histogram and curve, snapshotted for drawing.
pub(in crate::app) struct HistView {
    pane_id: u64,
    /// `None`: no data yet (frame not resident) or no finite sample.
    hist: Option<Arc<LevelHist>>,
    /// The curve the pane renders through, when its tone has one.
    curve: Option<Curve>,
    /// The curve may be edited here (not shared, not a constant image).
    editable: bool,
    /// Why the curve is read-only or absent, in one short line.
    note: Option<String>,
    /// The data axis: the extent, widened to the curve's ends (or the global
    /// statistics' extent), always drawable.
    pub(in crate::app) axis: Axis,
    /// The y scale in effect (the pane's choice, else automatic).
    log: bool,
    /// Where the pixel under the shared cursor sits on the axis: marked on the
    /// plot while the pointer is over the images (`over_view`).
    pub(in crate::app) cursor: Option<f32>,
}

impl HistView {
    fn integer(&self) -> bool {
        self.hist.as_ref().is_some_and(|h| h.integer)
    }

    fn fmt(&self, v: f32) -> String {
        fmt_value(v, self.integer())
    }
}

impl CimApp {
    /// Snapshot pane `idx`'s histogram and curve under the tone being edited
    /// (`contrast` / `tone`, the panel's working copies).
    pub(in crate::app) fn hist_view(
        &self,
        idx: usize,
        contrast: ContrastMode,
        tone: &ToneOptions,
    ) -> HistView {
        let pane_id = self.panes[idx].id;
        let f = self.frame_disp(idx);
        let hist = self.panes[idx]
            .hist
            .as_ref()
            .filter(|h| h.key == (pane_id, f))
            .and_then(|h| h.data.clone());
        let frame = self.panes[idx].media.resident(f);
        let mask = self.panes[idx].media.is_mask() || frame.as_ref().is_some_and(|f| f.is_mask());
        let constant = hist.as_ref().is_some_and(|h| h.is_constant());
        let curve = frame
            .as_ref()
            .filter(|_| hist.is_some() && !contrast.full_range() && !mask)
            .map(|fr| match tone.curve.filter(|_| !tone.share_clip) {
                Some(c) => c,
                None => self.tone_curve(idx, fr),
            });
        let editable = curve.is_some() && !tone.share_clip && !constant;
        let note = if hist.is_none() {
            None
        } else if mask {
            Some(t!("lut.ro_mask").into_owned())
        } else if contrast.full_range() {
            Some(t!("lut.ro_operator", tone = contrast.label()).into_owned())
        } else if tone.share_clip {
            Some(t!("lut.ro_shared").into_owned())
        } else if constant {
            Some(t!("lut.one_value").into_owned())
        } else {
            None
        };
        // Under global statistics (the pane's own, or the Control's it
        // shares) the axis is every resident frame's min/max — not this
        // frame's own, which moves frame to frame, nor the global clip, which
        // is narrower — so it holds still while a sequence plays.
        let control = self.control.min(self.panes.len() - 1);
        let global = curve.and(if tone.share_clip {
            self.global_extent(control)
        } else {
            self.global_extent(idx)
        });
        let axis = match &hist {
            Some(h) => {
                let mut a = match global {
                    Some((lo, hi)) => Axis::new(lo, hi),
                    None => Axis::new(h.min, h.max),
                };
                if let Some(c) = &curve {
                    a = a.including(c.lo(), c.hi());
                }
                a.drawable()
            }
            None => Axis::new(0.0, 1.0),
        };
        let log = self.panes[idx]
            .hist_log
            .unwrap_or_else(|| hist.as_ref().is_some_and(|h| h.spike().is_some()));
        // The shared cursor's pixel in this pane's frame (it replicates on
        // every pane, so it needn't be over this one).
        let cursor = self
            .cursor_img
            .zip(frame.as_ref())
            .filter(|_| hist.is_some())
            .and_then(|(p, fr)| {
                (p.x >= 0.0 && p.y >= 0.0)
                    .then(|| fr.pixel_level(p.x as usize, p.y as usize))
                    .flatten()
            });
        HistView {
            pane_id,
            hist,
            curve,
            editable,
            note,
            axis,
            log,
            cursor,
        }
    }

    /// The output histogram of pane `idx` through `curve`, cached on the
    /// pane's histogram (keyed on the curve; the cache itself is per frame).
    fn output_hist(&self, idx: usize, curve: &Curve) -> Option<[u64; 256]> {
        let hc = self.panes[idx].hist.as_ref()?;
        let h = hc.data.as_ref()?;
        if let Some((c, out)) = hc.output.get() {
            if c == *curve {
                return Some(out);
            }
        }
        let out = histo::output_histogram(h, curve);
        hc.output.set(Some((*curve, out)));
        Some(out)
    }

    /// The panel's **Histogram** section: a collapsible header (Lin | Log,
    /// reset, LUT editor toggle), the plot with the curve, the output ramp,
    /// the axis labels, the hover readout, the statistics and the black /
    /// white row. Edits land in `tone` (the panel's working copy).
    pub(super) fn draw_hist_section(
        &mut self,
        ui: &mut egui::Ui,
        idx: usize,
        contrast: ContrastMode,
        tone: &mut ToneOptions,
    ) {
        let v = self.hist_view(idx, contrast, tone);
        let mut log = v.log;
        let (mut reset, mut toggle_editor, mut title_clicked) = (false, false, false);
        let editor_open = self.config.lut_editor;
        let can_reset = v.editable && tone.curve.is_some();
        let id = ui.make_persistent_id("cim_transform_histogram");
        let mut header =
            egui::collapsing_header::CollapsingState::load_with_default_open(ui.ctx(), id, true)
                .show_header(ui, |ui| {
                    if ui
                        .add(
                            egui::Label::new(
                                egui::RichText::new(t!("transform.histogram")).strong(),
                            )
                            .selectable(false)
                            .sense(Sense::click()),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        title_clicked = true;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if icon_button(ui, Icon::PopOut, Some(editor_open), true, ICON_BTN)
                            .on_hover_text(t!("lut.open_hover"))
                            .clicked()
                        {
                            toggle_editor = true;
                        }
                        if icon_button(ui, Icon::Reset, None, can_reset, ICON_BTN)
                            .on_hover_text(t!("lut.reset_hover"))
                            .clicked()
                        {
                            reset = true;
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| lin_log(ui, &mut log));
                    });
                });
        if title_clicked {
            header.toggle();
        }
        if log != v.log {
            self.panes[idx].hist_log = Some(log);
        }
        if reset {
            tone.curve = None;
        }
        if toggle_editor {
            self.config.lut_editor = !editor_open;
        }
        header.body(|ui| self.draw_hist_body(ui, &v, tone));
    }

    fn draw_hist_body(&mut self, ui: &mut egui::Ui, v: &HistView, tone: &mut ToneOptions) {
        let w = ui.available_width();
        let mut curve = v.curve;
        ui.spacing_mut().item_spacing.y = 8.0;
        // Headroom under the header row, so a point at level 255 (the last
        // one usually is) clears the buttons above.
        ui.add_space(PANEL_PLOT_TOP_PAD);
        ui.scope(|ui| {
            // Plot, ramp and labels sit flush, as one strip.
            ui.spacing_mut().item_spacing.y = 0.0;
            if draw_plot(
                ui,
                Vec2::new(w, PANEL_PLOT_H),
                v,
                v.axis,
                false,
                &mut curve,
                &mut self.lut,
            ) {
                tone.curve = curve;
            }
            if let Some(c) = &curve {
                draw_ramp(ui, w, v.axis, c);
            }
            ui.add_space(2.0);
            x_labels(ui, w, v, v.axis, 3);
        });
        if let Some(note) = &v.note {
            ui.label(egui::RichText::new(note).small().color(MUTED));
        }

        // Readout: kept from the last hover, sized even when blank.
        let readout = self
            .lut
            .readout
            .filter(|r| r.0 == v.pane_id && v.hist.is_some());
        egui::Frame::NONE
            .stroke(Stroke::new(1.0_f32, CHIP_BORDER))
            .inner_margin(egui::Margin::symmetric(6, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let mono = |s: String| egui::RichText::new(s).monospace().size(11.0);
                    match readout {
                        Some((_, val, level)) => {
                            let out = level.map_or("—".into(), |l| l.to_string());
                            ui.label(mono(format!("in {} → out {out}", v.fmt(val))));
                        }
                        None => {
                            ui.label(mono(" ".into()));
                        }
                    }
                });
            });

        // egui ends the body's left indent line 2 px above the body's bottom:
        // with no row spacing after the chips and exactly 2 px under them, it
        // ends level with their bottom edge.
        ui.spacing_mut().item_spacing.y = 0.0;
        stat_chips(ui, v);
        ui.add_space(2.0);
    }

    /// The LUT editor, docked beside `anchor` (the Transformations panel, or
    /// the operator-parameters panel already docked to it), for pane `idx`.
    pub(crate) fn draw_lut_editor_window(&mut self, ctx: &egui::Context, anchor: Rect, idx: usize) {
        if let Some(cell) = self.panel_placed(ctx, PanelKind::LutEditor) {
            show_docked(ctx, PanelKind::LutEditor, cell, None, |ui| {
                ui.set_width(EDITOR_W);
                self.draw_lut_editor(ui, idx);
            });
            return;
        }
        let id = Id::unique("lut_editor");
        // The frame's stroke makes the window a little wider than its content;
        // dock by the width it really had, so on the left it keeps the gap.
        let width = ctx
            .memory(|m| m.area_rect(id))
            .map_or(EDITOR_W, |r| r.width().max(EDITOR_W));
        let shown = self
            .side_area(PanelKind::LutEditor, id, dock_beside(ctx, anchor, width))
            .show(ctx, |ui| {
                egui::Frame::window(ui.style())
                    .inner_margin(0.0)
                    .show(ui, |ui| {
                        ui.set_width(EDITOR_W);
                        self.draw_lut_editor(ui, idx);
                    });
            });
        self.side_dragged(PanelKind::LutEditor, &shown.response);
    }

    fn draw_lut_editor(&mut self, ui: &mut egui::Ui, idx: usize) {
        let contrast = self.visual(idx).contrast;
        let before = self.visual(idx).tone;
        let mut tone = before;
        let v = self.hist_view(idx, contrast, &tone);
        let integer = v.integer();

        // ---- Header: title, close --------------------------------------------
        egui::Frame::NONE
            .inner_margin(egui::Margin::symmetric(6, 4))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.strong(t!("lut.title"));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if close_button(ui).on_hover_text(t!("lut.close")).clicked() {
                            self.config.lut_editor = false;
                        }
                        self.dock_toggle_button(ui, PanelKind::LutEditor);
                    });
                });
            });

        egui::Frame::NONE
            .inner_margin(egui::Margin {
                left: 10,
                right: 10,
                top: 4,
                bottom: 10,
            })
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 8.0;
                let mut curve = v.curve;

                // ---- Toolbar: presets | X range, Y scale -------------------
                let mut preset = curve.map(|c| histo::preset_of(&c));
                let mut log = v.log;
                let mut x_range = self.lut.x_range;
                ui.horizontal(|ui| {
                    ui.add_enabled_ui(v.editable, |ui| {
                        let opts: Vec<(Option<Preset>, String)> = Preset::ORDER
                            .iter()
                            .map(|&p| (Some(p), preset_label(p)))
                            .collect();
                        segmented(ui, &mut preset, &opts);
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.horizontal(|ui| lin_log(ui, &mut log));
                        ui.label(egui::RichText::new("Y").small().color(MUTED));
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            let opts = [
                                (XRange::Data, t!("lut.x_data").into_owned()),
                                (XRange::Clip, t!("lut.x_clip").into_owned()),
                            ];
                            segmented(ui, &mut x_range, &opts);
                        });
                        ui.label(egui::RichText::new("X").small().color(MUTED));
                    });
                });
                if log != v.log {
                    self.panes[idx].hist_log = Some(log);
                }
                self.lut.x_range = x_range;
                // Linear straightens the curve between its current black and
                // white; Manual is not a shape, so picking it changes nothing.
                if let (Some(Preset::Linear), Some(c)) = (preset, curve) {
                    if histo::preset_of(&c) != Preset::Linear {
                        let new = Curve::linear(c.lo(), c.hi());
                        curve = Some(new);
                        tone.curve = Some(new);
                    }
                }

                // ---- Big plot ----------------------------------------------
                let axis = match (x_range, &curve) {
                    (XRange::Clip, Some(c)) => Axis::new(c.lo(), c.hi()).drawable(),
                    _ => v.axis,
                };
                let w = ui.available_width();
                if draw_plot(
                    ui,
                    Vec2::new(w, BIG_PLOT_H),
                    &v,
                    axis,
                    true,
                    &mut curve,
                    &mut self.lut,
                ) {
                    tone.curve = curve;
                }
                if let Some(note) = &v.note {
                    ui.label(egui::RichText::new(note).small().color(MUTED));
                }

                // ---- Output histogram | points table -----------------------
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    let out_w = ui.available_width() - TABLE_W - 16.0;
                    ui.vertical(|ui| {
                        ui.set_width(out_w);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let out = curve.and_then(|c| self.output_hist(idx, &c));
                        draw_output(ui, out.as_ref());
                    });
                    ui.vertical(|ui| {
                        ui.set_width(TABLE_W);
                        ui.spacing_mut().item_spacing.y = 4.0;
                        if let Some(c) = curve.as_mut() {
                            if self.draw_points_table(ui, &v, c, integer) {
                                tone.curve = Some(*c);
                            }
                        }
                    });
                });
            });

        if tone != before {
            self.visual_mut(idx).tone = tone;
        }
    }

    /// The editor's points table: `+ Add`, then one row per point (index, In,
    /// Out, remove). Returns whether `c` was edited.
    fn draw_points_table(
        &mut self,
        ui: &mut egui::Ui,
        v: &HistView,
        c: &mut Curve,
        integer: bool,
    ) -> bool {
        let mut edited = false;
        let pane = v.pane_id;
        ui.horizontal(|ui| {
            ui.label(caption(t!("lut.points")));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add = (c.points().len() < MAX_POINTS)
                    .then(|| histo::add_point(c, integer))
                    .flatten();
                if ui
                    .add_enabled(
                        v.editable && add.is_some(),
                        egui::Button::new(t!("lut.add")),
                    )
                    .on_hover_text(t!("lut.add_hover"))
                    .clicked()
                {
                    if let Some(i) = add.and_then(|p| c.insert(p)) {
                        self.lut.selected = Some((pane, i));
                        edited = true;
                    }
                }
            });
        });
        let (in_w, pct_w, out_w) = (66.0, 64.0, 48.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            ui.add_sized([18.0, 12.0], egui::Label::new(caption("#".into())));
            ui.add_sized([in_w, 12.0], egui::Label::new(caption(t!("lut.in"))));
            ui.add_sized([pct_w, 12.0], egui::Label::new(caption("%".into())))
                .on_hover_text(t!("lut.pct_hover"));
            ui.add_sized([out_w, 12.0], egui::Label::new(caption(t!("lut.out"))));
        });
        // The % column: the share of pixels at or below a point's value — the
        // clip percentile's own scale, so a Linear curve under a 0.1 % clip
        // reads about 0.1 % and 99.9 %.
        let cdf = v
            .hist
            .as_deref()
            .filter(|h| !h.is_constant() && h.total > 0)
            .map(histo::Cdf::new);
        let speed = value_speed(v.axis);
        let n = c.points().len();
        let mut remove = None;
        egui::ScrollArea::vertical()
            .max_height(150.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.add_enabled_ui(v.editable, |ui| {
                    for i in 0..n {
                        let [x0, y0] = c.points()[i];
                        let selected = self.lut.selected == Some((pane, i));
                        egui::Frame::NONE
                            .fill(if selected {
                                ROW_SELECTED
                            } else {
                                Color32::TRANSPARENT
                            })
                            .inner_margin(egui::Margin::symmetric(4, 2))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.add_sized(
                                        [18.0, 18.0],
                                        egui::Label::new(
                                            egui::RichText::new((i + 1).to_string())
                                                .monospace()
                                                .color(MUTED),
                                        ),
                                    );
                                    let p = c.points();
                                    let lo = if i > 0 {
                                        p[i - 1][0]
                                    } else {
                                        f32::NEG_INFINITY
                                    };
                                    let hi = p.get(i + 1).map_or(f32::INFINITY, |q| q[0]);
                                    let (mut x, mut y) = (x0, y0);
                                    let rx = ui.add_sized(
                                        [in_w, 20.0],
                                        egui::DragValue::new(&mut x)
                                            .speed(speed)
                                            .range(lo..=hi)
                                            .max_decimals(if integer { 0 } else { 6 }),
                                    );
                                    let rp = ui
                                        .add_enabled_ui(cdf.is_some(), |ui| {
                                            let pct0 =
                                                cdf.as_ref().map_or(0.0, |d| d.percent_at(x));
                                            let mut pct = pct0;
                                            let r = ui.add_sized(
                                                [pct_w, 20.0],
                                                egui::DragValue::new(&mut pct)
                                                    .speed(0.05)
                                                    .range(0.0..=100.0)
                                                    .max_decimals(2)
                                                    .suffix(" %"),
                                            );
                                            if let Some(d) = cdf.as_ref().filter(|_| pct != pct0) {
                                                let nx = d.value_at(pct);
                                                let nx = if integer { nx.round() } else { nx };
                                                x = nx.clamp(lo, hi);
                                            }
                                            r
                                        })
                                        .inner;
                                    let end = i == 0 || i + 1 == n;
                                    let ry = ui
                                        .add_enabled_ui(!end, |ui| {
                                            ui.add_sized(
                                                [out_w, 20.0],
                                                egui::DragValue::new(&mut y)
                                                    .speed(0.5)
                                                    .range(0.0..=LEVEL_MAX)
                                                    .max_decimals(1),
                                            )
                                        })
                                        .inner;
                                    if [&rx, &rp, &ry]
                                        .iter()
                                        .any(|r| r.clicked() || r.dragged() || r.gained_focus())
                                    {
                                        self.lut.selected = Some((pane, i));
                                    }
                                    if x != x0 || y != y0 {
                                        c.set(i, [x, y]);
                                        edited = true;
                                    }
                                    if ui
                                        .add_enabled_ui(n > 2, |ui| {
                                            icon_button(ui, Icon::Remove, None, n > 2, ICON_SMALL)
                                        })
                                        .inner
                                        .on_hover_text(t!("lut.remove_hover"))
                                        .clicked()
                                    {
                                        remove = Some(i);
                                    }
                                });
                            });
                    }
                });
            });
        if let Some(i) = remove {
            if c.remove(i) {
                edited = true;
                self.lut.selected = None;
            }
        }
        ui.add(
            egui::Label::new(
                egui::RichText::new(t!("lut.table_hint"))
                    .small()
                    .color(MUTED),
            )
            .wrap(),
        );
        edited
    }
}

/// The plot: histogram, dimmed clip zones, peak, curve and its handles, the
/// hover cursor — the panel's (`big == false`) or the editor's, which adds
/// vertical gridlines, level and value labels, a crosshair and a tooltip.
/// Edits `curve` in place when the view is editable; returns whether it did.
fn draw_plot(
    ui: &mut egui::Ui,
    size: Vec2,
    v: &HistView,
    axis: Axis,
    big: bool,
    curve: &mut Option<Curve>,
    lut: &mut LutState,
) -> bool {
    let (outer, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let rect = if big {
        Rect::from_min_max(
            outer.min + Vec2::new(Y_LABELS_W, BIG_TOP_PAD),
            outer.max - Vec2::new(0.0, X_LABELS_H),
        )
    } else {
        outer
    };
    let painter = ui.painter_at(outer);
    paint_plot_base(&painter, rect, 0.0, big);
    if big {
        for q in 0..=4 {
            let l = (q as f32 * 64.0).min(LEVEL_MAX);
            painter.text(
                Pos2::new(
                    rect.left() - 6.0,
                    rect.bottom() - rect.height() * l / LEVEL_MAX,
                ),
                Align2::RIGHT_CENTER,
                format!("{}", l as u32),
                FontId::monospace(10.0),
                MUTED,
            );
        }
    }

    let Some(h) = v.hist.as_deref() else {
        // No data: an empty frame with a dashed inner border.
        let r = rect.shrink(6.0);
        let s = Stroke::new(1.0_f32, Color32::from_gray(70));
        let c = [
            r.left_top(),
            r.right_top(),
            r.right_bottom(),
            r.left_bottom(),
            r.left_top(),
        ];
        for w in c.windows(2) {
            painter.extend(egui::Shape::dashed_line(&[w[0], w[1]], s, 4.0, 4.0));
        }
        painter.text(
            rect.center(),
            Align2::CENTER_CENTER,
            t!("lut.no_data"),
            FontId::proportional(11.0),
            MUTED,
        );
        if big {
            painter.text(
                Pos2::new(rect.left(), rect.bottom() + 3.0),
                Align2::LEFT_TOP,
                "—",
                FontId::monospace(10.0),
                MUTED,
            );
        }
        return false;
    };

    let x_of = |val: f32| value_to_x(val, axis, rect.left(), rect.width());
    let y_of = |l: f32| rect.bottom() - l / LEVEL_MAX * rect.height();
    let ncols = (rect.width().round() as usize).max(1);
    let cols = histo::columns(h, axis, ncols);
    let col_w = rect.width() / ncols as f32;

    // ---- Histogram -------------------------------------------------------
    let spike_x = h.spike().map(|i| x_of(h.value(i)));
    if h.is_constant() || h.distinct() <= histo::FEW_VALUES {
        // Labels / classes (or one value): a bar at each true value.
        let peak = h.bins.iter().copied().max().unwrap_or(1) as f64;
        for (i, &c) in h.bins.iter().enumerate().filter(|(_, &c)| c > 0) {
            let x = x_of(h.value(i));
            let top = rect.bottom() - histo::height(c as f64, peak, v.log) * rect.height();
            let bar =
                Rect::from_min_max(Pos2::new(x - 1.5, top), Pos2::new(x + 1.5, rect.bottom()));
            let col = if Some(x) == spike_x { CLIPPED } else { OUTLINE };
            painter.rect_filled(bar, 0.0, col);
        }
    } else {
        let peak = cols.iter().copied().fold(0.0, f64::max);
        let tops: Vec<f32> = cols
            .iter()
            .map(|&m| rect.bottom() - histo::height(m, peak, v.log) * rect.height())
            .collect();
        let mut mesh = Mesh::default();
        for (c, &top) in tops.iter().enumerate() {
            if top < rect.bottom() {
                let x0 = rect.left() + c as f32 * col_w;
                mesh.add_colored_rect(
                    Rect::from_min_max(Pos2::new(x0, top), Pos2::new(x0 + col_w, rect.bottom())),
                    FILL,
                );
            }
        }
        painter.add(egui::Shape::mesh(mesh));
        let first = tops.iter().position(|&t| t < rect.bottom());
        let last = tops.iter().rposition(|&t| t < rect.bottom());
        if let (Some(a), Some(b)) = (first, last) {
            let mut line = vec![Pos2::new(rect.left() + a as f32 * col_w, rect.bottom())];
            line.extend(
                (a..=b).map(|c| Pos2::new(rect.left() + (c as f32 + 0.5) * col_w, tops[c])),
            );
            line.push(Pos2::new(
                rect.left() + (b + 1) as f32 * col_w,
                rect.bottom(),
            ));
            painter.add(egui::Shape::line(line, Stroke::new(1.0_f32, OUTLINE)));
        }
        // A spike bin (most of the image at one value) is flagged in orange.
        if let Some(x) = spike_x {
            let c = (((x - rect.left()) / col_w) as usize).min(ncols - 1);
            let top = tops[c].min(rect.bottom() - 2.0);
            painter.rect_filled(
                Rect::from_min_max(Pos2::new(x - 1.0, top), Pos2::new(x + 1.0, rect.bottom())),
                0.0,
                CLIPPED,
            );
        }
    }

    // ---- Dimmed zones: what clips to black / white -----------------------
    if let Some(c) = curve.as_ref() {
        let (xl, xh) = (
            x_of(c.lo()).clamp(rect.left(), rect.right()),
            x_of(c.hi()).clamp(rect.left(), rect.right()),
        );
        if xl > rect.left() {
            painter.rect_filled(
                Rect::from_x_y_ranges(rect.left()..=xl, rect.y_range()),
                0.0,
                DIM,
            );
        }
        if xh < rect.right() {
            painter.rect_filled(
                Rect::from_x_y_ranges(xh..=rect.right(), rect.y_range()),
                0.0,
                DIM,
            );
        }
    }

    // ---- Peak: dashed amber line with a small triangle on top ------------
    if let Some(p) = h.peak() {
        let x = x_of(h.value(p));
        painter.extend(egui::Shape::dashed_line(
            &[Pos2::new(x, rect.top() + 4.0), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, PEAK),
            2.0,
            3.0,
        ));
        paint_peak(&painter, rect, x, PEAK);
    }

    // ---- The pixel under the cursor: the peak's marker, in green ----------
    if let Some(val) = v.cursor.filter(|_| over_view(ui.ctx())) {
        let x = x_of(val);
        painter.extend(egui::Shape::dashed_line(
            &[Pos2::new(x, rect.top() + 4.0), Pos2::new(x, rect.bottom())],
            Stroke::new(1.0_f32, CURSOR_LEVEL),
            2.0,
            3.0,
        ));
        paint_peak(&painter, rect, x, CURSOR_LEVEL);
    }

    // ---- Editing -----------------------------------------------------------
    let integer = h.integer;
    let point_at = |pos: Pos2| -> [f32; 2] {
        let x = pos.x.clamp(rect.left(), rect.right());
        let mut val = x_to_value(x, axis, rect.left(), rect.width());
        if integer {
            val = val.round();
        }
        let y = pos.y.clamp(rect.top(), rect.bottom());
        let l = (rect.bottom() - y) / rect.height() * LEVEL_MAX;
        [val.clamp(axis.min, axis.max), l.round()]
    };
    let hit = |c: &Curve, pos: Pos2| -> Option<usize> {
        c.points()
            .iter()
            .enumerate()
            .map(|(i, p)| (i, Pos2::new(x_of(p[0]), y_of(p[1])).distance(pos)))
            .filter(|&(_, d)| d <= CURVE_HANDLE_HIT)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(i, _)| i)
    };
    let pointer = ui.input(|i| i.pointer.interact_pos());
    let drag_id = resp.id.with("curve_drag");
    let mut edited = false;
    let mut active = None;
    if let (Some(c), true) = (curve.as_mut(), v.editable) {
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
                if let Some(i) = dragging {
                    lut.selected = Some((v.pane_id, i));
                }
            }
            if let Some(i) = dragging.filter(|_| resp.dragged()) {
                let p = point_at(pos);
                if c.points()[i] != p {
                    c.set(i, p);
                    edited = true;
                }
            }
            if resp.secondary_clicked() {
                if let Some(i) = hit(c, pos) {
                    if c.remove(i) {
                        edited = true;
                        lut.selected = None;
                    }
                }
            }
        }
        ui.data_mut(|d| match dragging {
            Some(i) => {
                d.insert_temp(drag_id, i);
            }
            None => {
                d.remove::<usize>(drag_id);
            }
        });
        active = dragging.or_else(|| pointer.filter(|_| resp.hovered()).and_then(|p| hit(c, p)));
        if resp.hovered() || dragging.is_some() {
            ui.ctx().set_cursor_icon(match (dragging, active) {
                (Some(_), _) => egui::CursorIcon::Grabbing,
                (None, Some(_)) => egui::CursorIcon::Grab,
                (None, None) => egui::CursorIcon::Crosshair,
            });
        }
    }

    // ---- Hover: cursor line, readout (and the big plot's crosshair + tip) --
    let hover = resp.hover_pos().filter(|p| rect.contains(*p));
    if let Some(pos) = hover {
        let val = x_to_value(pos.x, axis, rect.left(), rect.width());
        let val = if integer { val.round() } else { val };
        let level = curve.as_ref().map(|c| c.map_u8()(val));
        lut.readout = Some((v.pane_id, val, level));
        painter.vline(pos.x, rect.y_range(), Stroke::new(1.0_f32, CURSOR));
        if big {
            if let Some(l) = level {
                painter.hline(rect.x_range(), y_of(l as f32), Stroke::new(1.0_f32, CURSOR));
            }
        }
    }

    // ---- Curve and handles -------------------------------------------------
    if let Some(c) = curve.as_ref() {
        let col = if v.editable {
            ACCENT
        } else {
            ACCENT.gamma_multiply(0.4)
        };
        let clamp_x = |x: f32| x.clamp(rect.left(), rect.right());
        let mut line = vec![Pos2::new(rect.left(), y_of(c.level(axis.min)))];
        line.extend(
            c.points()
                .iter()
                .map(|p| Pos2::new(clamp_x(x_of(p[0])), y_of(p[1]))),
        );
        line.push(Pos2::new(rect.right(), y_of(c.level(axis.max))));
        painter.add(egui::Shape::line(line, Stroke::new(1.6_f32, col)));
        if v.editable {
            // The handles sit on their own layer just above the panel's,
            // unclipped by the plot and the window, so a point at an edge (the
            // ends usually are) shows whole.
            let parent = ui.layer_id();
            let layer = egui::LayerId::new(parent.order, parent.id.with("curve_handles"));
            ui.ctx().set_sublayer(parent, layer);
            let hp = ui.ctx().layer_painter(layer);
            let selected = lut.selected.filter(|s| s.0 == v.pane_id).map(|s| s.1);
            for (i, p) in c.points().iter().enumerate() {
                let filled = active == Some(i) || selected == Some(i);
                hp.circle(
                    Pos2::new(x_of(p[0]), y_of(p[1])),
                    4.0,
                    if filled { ACCENT } else { BG },
                    Stroke::new(1.5_f32, ACCENT),
                );
            }
        }
    }

    if big {
        // Value labels at quarters below the plot.
        for q in 0..=4 {
            let x = rect.left() + rect.width() * q as f32 / 4.0;
            let val = x_to_value(x, axis, rect.left(), rect.width());
            let align = match q {
                0 => Align2::LEFT_TOP,
                4 => Align2::RIGHT_TOP,
                _ => Align2::CENTER_TOP,
            };
            painter.text(
                Pos2::new(x, rect.bottom() + 4.0),
                align,
                v.fmt(val),
                FontId::monospace(10.0),
                MUTED,
            );
        }
        // Tooltip beside the pointer.
        if let (Some(pos), Some((_, val, level))) = (hover, lut.readout) {
            let text = format!(
                "in  {}\nout {}",
                v.fmt(val),
                level.map_or("—".into(), |l| l.to_string()),
            );
            let galley = ui
                .painter()
                .layout_no_wrap(text, FontId::monospace(11.0), Color32::WHITE);
            let mut tip = Rect::from_min_size(
                pos + Vec2::new(12.0, -galley.size().y - 18.0),
                galley.size(),
            )
            .expand(6.0);
            if tip.right() > rect.right() {
                tip = tip.translate(Vec2::new(-tip.width() - 24.0, 0.0));
            }
            if tip.top() < rect.top() {
                tip = tip.translate(Vec2::new(0.0, rect.top() - tip.top()));
            }
            let parent = ui.layer_id();
            let layer = egui::LayerId::new(parent.order, parent.id.with("curve_tip"));
            ui.ctx().set_sublayer(parent, layer);
            let tp = ui.ctx().layer_painter(layer);
            tp.rect(
                tip,
                0.0,
                Color32::from_rgb(0x22, 0x22, 0x22),
                Stroke::new(1.0_f32, CHIP_BORDER),
                egui::StrokeKind::Middle,
            );
            tp.galley(tip.min + Vec2::splat(6.0), galley, Color32::WHITE);
        }
    }
    if v.editable && active.is_none() && !big {
        resp.on_hover_text(t!("transform.curve_hover"));
    }
    edited
}

/// A plot's background over `rect` and its gridlines: levels at quarters of
/// the height under `top_pad` (the headroom above the top level), and with
/// `vertical` values at quarters too.
fn paint_plot_base(painter: &egui::Painter, rect: Rect, top_pad: f32, vertical: bool) {
    painter.rect_filled(rect, 0.0, BG);
    let h = rect.height() - top_pad;
    for q in 1..=4 {
        let y = rect.bottom() - h * q as f32 / 4.0;
        painter.hline(rect.x_range(), y, Stroke::new(1.0_f32, GRID));
        if vertical && q < 4 {
            let x = rect.left() + rect.width() * q as f32 / 4.0;
            painter.vline(x, rect.y_range(), Stroke::new(1.0_f32, GRID));
        }
    }
}

/// Whether the pointer is over the images, not over a window or bar — so the
/// histogram's cursor marker goes while the pointer is on the panel itself
/// (whose own hover would otherwise read as a pixel of the pane under it).
fn over_view(ctx: &egui::Context) -> bool {
    ctx.pointer_hover_pos()
        .and_then(|p| ctx.layer_id_at(p))
        .is_some_and(|l| l.order == egui::Order::Background)
}

/// The peak marker: a small downward triangle at `x` on the plot's top edge.
fn paint_peak(painter: &egui::Painter, rect: Rect, x: f32, col: Color32) {
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(x - 4.0, rect.top()),
            Pos2::new(x + 4.0, rect.top()),
            Pos2::new(x, rect.top() + 5.0),
        ],
        col,
        Stroke::NONE,
    ));
}

/// Headroom above the zone plot's tallest line, room for the peak markers.
const ZONE_TOP_PAD: f32 = 15.0;

/// The **Zone statistics** plot (`region_stats.rs`): the panel plot's
/// background, grid and peak markers, but one plain line per media in its
/// colour — `series[i]` is `(colour, bins on axis)` — each normalised to its
/// own peak so the shapes compare whatever the pixel counts. No curve. The
/// hover snaps to a bin and reports the one line nearest the cursor's height:
/// a dot on it and a tooltip with that media's swatch, the value and the
/// count. `zoom` is the part of the axis shown (its gestures are handled here);
/// the peaks are then those in view. Returns the axis drawn.
// The plot's inputs are all distinct (data, axis, emphasis, scale, format);
// a struct for one call site would only rename them.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_zone_plot(
    ui: &mut egui::Ui,
    size: Vec2,
    axis: &histo::ZoneAxis,
    series: &[(Color32, &[u64])],
    selected: Option<usize>,
    focus: Option<usize>,
    log: bool,
    integer: bool,
    zoom: &mut PlotZoom,
) -> Axis {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let painter = ui.painter_at(rect);
    paint_plot_base(&painter, rect, ZONE_TOP_PAD, true);
    let whole = Axis::new(axis.min, axis.max).drawable();
    let full = (whole.min as f64, whole.max as f64);
    // As close as a few of the finest bins.
    let steps = (axis.fine(integer).n.max(2) - 1) as f64;
    let min_span = (full.1 - full.0) * (4.0 / steps).min(1.0);
    let (lo, hi) = zoom.interact(ui, &resp, rect, full, min_span);
    let dax = Axis::new(lo as f32, hi as f32);
    let groups = axis.groups(dax.min, dax.max);
    let x_of = |g: usize| value_to_x(groups.value(axis, g), dax, rect.left(), rect.width());
    let all = groups.first..=groups.last;
    let in_view = |g: &usize| (dax.min..=dax.max).contains(&groups.value(axis, *g));
    // Each media's counts, from run `groups.first` on.
    let series: Vec<(Color32, Vec<u64>)> = series
        .iter()
        .map(|(c, b)| (*c, all.clone().map(|g| groups.count(b, g)).collect()))
        .collect();
    let count = |s: usize, g: usize| series[s].1[g - groups.first];
    let plot_h = rect.height() - ZONE_TOP_PAD;
    let peaks: Vec<u64> = (0..series.len())
        .map(|s| {
            let shown = all.clone().filter(in_view).map(|g| count(s, g));
            shown.max().unwrap_or(0)
        })
        .collect();
    let y_of = |s: usize, g: usize| {
        rect.bottom() - histo::height(count(s, g) as f64, peaks[s] as f64, log) * plot_h
    };
    // The hover: the bin under the cursor and the line it reports.
    let hovering = resp
        .hover_pos()
        .filter(|p| rect.contains(*p) && !zoom.selecting());
    let hover = hovering.map(|pos| {
        let bin = axis.bin(x_to_value(pos.x, dax, rect.left(), rect.width())) / groups.per;
        let ys: Vec<Option<f32>> = (0..series.len())
            .map(|s| (peaks[s] > 0).then(|| y_of(s, bin)))
            .collect();
        (pos, bin, histo::closest_series(&ys, pos.y))
    });
    for s in histo::paint_order(series.len(), selected, focus) {
        if peaks[s] == 0 {
            continue;
        }
        let col = &fade(series[s].0, s, focus);
        let stroke = Stroke::new(1.4_f32, *col);
        if axis.n <= 1 {
            // A constant zone: a single spike.
            painter.vline(x_of(0), y_of(s, 0)..=rect.bottom(), stroke);
        } else {
            let pts = all
                .clone()
                .map(|i| Pos2::new(x_of(i), y_of(s, i)))
                .collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
        // The fullest bin in view (the first on a tie).
        let shown = all.clone().filter(in_view);
        if let Some(p) = shown.max_by_key(|&g| (count(s, g), std::cmp::Reverse(g))) {
            paint_peak(&painter, rect, x_of(p), *col);
        }
    }

    zoom.paint_band(ui, rect, (lo, hi));

    let Some((_, bin, s)) = hover else {
        return dax;
    };
    let x = x_of(bin);
    painter.vline(x, rect.y_range(), Stroke::new(1.0_f32, CURSOR));
    let Some(s) = s else {
        return dax;
    };
    let col = series[s].0;
    let dot = Pos2::new(x, y_of(s, bin));
    painter.circle(dot, 3.5, col, Stroke::new(1.5_f32, BG));

    let text = t!(
        "zone.tip",
        value = fmt_value(groups.value(axis, bin), integer),
        count = histo::fmt_count(count(s, bin)),
    );
    paint_series_tip(ui, rect, dot, col, text.into_owned());
    dax
}

/// A comparison plot line's colour: faded when another media (`focus`, its
/// table row hovered) is singled out.
pub(super) fn fade(col: Color32, s: usize, focus: Option<usize>) -> Color32 {
    if focus.is_some_and(|f| f != s) {
        col.gamma_multiply(0.25)
    } else {
        col
    }
}

/// The hover tooltip of a media-comparison plot: beside `dot` (the hovered
/// point, on the line of colour `col`), a swatch of that colour and `text`,
/// kept inside `plot`, on a layer above the window.
pub(super) fn paint_series_tip(ui: &egui::Ui, plot: Rect, dot: Pos2, col: Color32, text: String) {
    let galley = ui
        .painter()
        .layout_no_wrap(text, FontId::monospace(11.0), TIP_TEXT);
    let (swatch, gap, pad) = (Vec2::new(8.0, 3.0), 6.0, Vec2::new(8.0, 4.0));
    let size = Vec2::new(swatch.x + gap + galley.size().x, galley.size().y) + 2.0 * pad;
    let mut tip = Rect::from_min_size(Pos2::new(dot.x + 10.0, dot.y - size.y / 2.0), size);
    if tip.right() > plot.right() {
        tip = tip.translate(Vec2::new(-size.x - 20.0, 0.0));
    }
    let dy =
        (plot.top() + 2.0 - tip.top()).max(0.0) + (plot.bottom() - 2.0 - tip.bottom()).min(0.0);
    tip = tip.translate(Vec2::new(0.0, dy));
    let parent = ui.layer_id();
    let layer = egui::LayerId::new(parent.order, parent.id.with("series_tip"));
    ui.ctx().set_sublayer(parent, layer);
    let tp = ui.ctx().layer_painter(layer);
    tp.rect(
        tip,
        0.0,
        TIP_BG,
        Stroke::new(1.0_f32, TIP_BORDER),
        egui::StrokeKind::Middle,
    );
    let inner = tip.shrink2(pad);
    tp.rect_filled(
        Rect::from_center_size(
            Pos2::new(inner.left() + swatch.x / 2.0, inner.center().y),
            swatch,
        ),
        0.0,
        col,
    );
    tp.galley(
        Pos2::new(inner.left() + swatch.x + gap, inner.top()),
        galley,
        TIP_TEXT,
    );
}

const TIP_BG: Color32 = Color32::from_rgb(0x11, 0x11, 0x11);
const TIP_BORDER: Color32 = Color32::from_rgb(0x4a, 0x4a, 0x4a);
const TIP_TEXT: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xe8);

/// The output ramp under the panel's plot: for each x, the grey the curve
/// maps that value to. Exact, since the curve is piecewise linear: one
/// gradient quad per segment, flat past the ends.
fn draw_ramp(ui: &mut egui::Ui, w: f32, axis: Axis, c: &Curve) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, RAMP_H), Sense::hover());
    let x_of = |val: f32| {
        value_to_x(val, axis, rect.left(), rect.width()).clamp(rect.left(), rect.right())
    };
    let grey = |l: f32| Color32::from_gray(l.round().clamp(0.0, 255.0) as u8);
    let mut stops: Vec<(f32, f32)> = vec![(rect.left(), c.level(axis.min))];
    stops.extend(c.points().iter().map(|p| (x_of(p[0]), p[1])));
    stops.push((rect.right(), c.level(axis.max)));
    let mut mesh = Mesh::default();
    for s in stops.windows(2) {
        let ((x0, l0), (x1, l1)) = (s[0], s[1]);
        if x1 <= x0 {
            continue;
        }
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(Pos2::new(x0, rect.top()), grey(l0));
        mesh.colored_vertex(Pos2::new(x1, rect.top()), grey(l1));
        mesh.colored_vertex(Pos2::new(x1, rect.bottom()), grey(l1));
        mesh.colored_vertex(Pos2::new(x0, rect.bottom()), grey(l0));
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
    ui.painter().add(egui::Shape::mesh(mesh));
}

/// `n` evenly spaced value labels (ends aligned to the edges) under a plot.
fn x_labels(ui: &mut egui::Ui, w: f32, v: &HistView, axis: Axis, n: usize) {
    if v.hist.is_none() {
        ui.allocate_exact_size(Vec2::new(w, 13.0), Sense::hover());
        return;
    }
    value_labels(ui, w, axis, n, |val| v.fmt(val));
}

/// `n` evenly spaced labels of `axis` (ends aligned to the edges), `w` wide.
pub(super) fn value_labels(
    ui: &mut egui::Ui,
    w: f32,
    axis: Axis,
    n: usize,
    fmt: impl Fn(f32) -> String,
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, 13.0), Sense::hover());
    for k in 0..n {
        let t = k as f32 / (n - 1) as f32;
        let x = rect.left() + t * rect.width();
        let align = match k {
            0 => Align2::LEFT_TOP,
            _ if k + 1 == n => Align2::RIGHT_TOP,
            _ => Align2::CENTER_TOP,
        };
        ui.painter().text(
            Pos2::new(x, rect.top()),
            align,
            fmt(x_to_value(x, axis, rect.left(), rect.width())),
            FontId::monospace(10.0),
            MUTED,
        );
    }
}

/// Min / Peak / Mean / Max, four equal chips.
fn stat_chips(ui: &mut egui::Ui, v: &HistView) {
    let h = v.hist.as_deref();
    let dash = || "—".to_owned();
    let chips: [(String, String, bool); 4] = [
        (
            t!("lut.min").into_owned(),
            h.map_or_else(dash, |h| v.fmt(h.min)),
            false,
        ),
        (
            t!("lut.peak").into_owned(),
            h.and_then(|h| h.peak().map(|p| v.fmt(h.value(p))))
                .unwrap_or_else(dash),
            true,
        ),
        (
            t!("lut.mean").into_owned(),
            h.map_or_else(dash, |h| v.fmt(h.mean as f32)),
            false,
        ),
        (
            t!("lut.max").into_owned(),
            h.map_or_else(dash, |h| v.fmt(h.max)),
            false,
        ),
    ];
    let gap = 6.0;
    // Four chips and three gaps span the row exactly, flush with the rows above.
    let chip = egui::Frame::NONE
        .fill(CHIP_BG)
        .stroke(Stroke::new(1.0_f32, CHIP_BORDER))
        .inner_margin(egui::Margin::symmetric(6, 3));
    let chip_w = (ui.available_width() - 3.0 * gap) / 4.0;
    // The content width is the chip's less everything the frame adds round it
    // — margin **and** stroke (egui ≥ 0.31 counts the stroke in a frame's
    // size). Leaving the stroke out made the row 8 px wider than the panel, and
    // the Transformations window grew by that much every frame.
    let content_w = chip_w - chip.total_margin().sum().x;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (label, value, peak) in chips {
            chip.show(ui, |ui| {
                ui.set_width(content_w);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 3.0;
                        ui.label(caption(label.into()));
                        if peak {
                            let (r, _) = ui.allocate_exact_size(Vec2::splat(6.0), Sense::hover());
                            ui.painter().circle_filled(r.center(), 2.5, PEAK);
                        }
                    });
                    ui.label(egui::RichText::new(value).monospace().size(12.0));
                });
            });
        }
    });
}

/// The editor's Output · 8-bit histogram: 256 levels, the clipped ends in
/// orange at full height.
fn draw_output(ui: &mut egui::Ui, out: Option<&[u64; 256]>) {
    ui.label(caption(t!("lut.output")));
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), OUT_PLOT_H), Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, BG);
    if let Some(out) = out {
        let inner = rect.shrink2(Vec2::new(2.0, 0.0));
        let peak = out[1..255]
            .iter()
            .copied()
            .max()
            .filter(|&m| m > 0)
            .unwrap_or_else(|| out.iter().copied().max().unwrap_or(1).max(1))
            as f64;
        let bw = inner.width() / 256.0;
        let mut mesh = Mesh::default();
        for (l, &c) in out.iter().enumerate().filter(|(_, &c)| c > 0) {
            let clipped = l == 0 || l == 255;
            let hgt = if clipped {
                1.0
            } else {
                histo::height(c as f64, peak, false)
            };
            let x0 = inner.left() + l as f32 * bw;
            let r = Rect::from_min_max(
                Pos2::new(x0, inner.bottom() - hgt * inner.height()),
                Pos2::new(x0 + bw.max(1.0), inner.bottom()),
            );
            mesh.add_colored_rect(
                r,
                if clipped {
                    CLIPPED
                } else {
                    Color32::from_gray(150)
                },
            );
        }
        painter.add(egui::Shape::mesh(mesh));
    }
    ui.label(
        egui::RichText::new(t!("lut.output_note"))
            .small()
            .color(MUTED),
    );
}

/// A small uppercase muted caption.
pub(super) fn caption(s: std::borrow::Cow<'_, str>) -> egui::RichText {
    egui::RichText::new(s.to_uppercase())
        .size(10.0)
        .color(MUTED)
}

/// A drag speed that crosses the axis in a few hundred points.
fn value_speed(axis: Axis) -> f64 {
    ((axis.max - axis.min) as f64 / 400.0).max(1e-6)
}

fn preset_label(p: Preset) -> String {
    match p {
        Preset::Linear => t!("lut.linear"),
        Preset::Manual => t!("lut.manual"),
    }
    .into_owned()
}

/// The `Lin | Log` y-scale toggle.
pub(super) fn lin_log(ui: &mut egui::Ui, log: &mut bool) {
    segmented(
        ui,
        log,
        &[
            (false, t!("lut.lin").into_owned()),
            (true, t!("lut.log").into_owned()),
        ],
    );
}

/// A segmented control: touching selectable labels, the chosen one filled
/// (its text white: egui would draw it in the selection colour, the fill's).
pub(crate) fn segmented<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    value: &mut T,
    opts: &[(T, String)],
) -> bool {
    let mut changed = false;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.spacing_mut().button_padding = Vec2::new(7.0, 2.0);
        let vis = ui.visuals_mut();
        vis.selection.bg_fill = PRESSED_BORDER;
        vis.selection.stroke = Stroke::new(1.0_f32, PRESSED_BORDER);
        vis.widgets.inactive.weak_bg_fill = Color32::from_rgb(0x2e, 0x2e, 0x2e);
        vis.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(0x47, 0x47, 0x47));
        // Inside a right-to-left row the items are laid out backwards; walk
        // them backwards too so the control still reads left to right.
        let rtl = ui.layout().prefer_right_to_left();
        let order: Vec<&(T, String)> = if rtl {
            opts.iter().rev().collect()
        } else {
            opts.iter().collect()
        };
        let mut hovered = None;
        for (val, label) in order {
            let on = *value == *val;
            let mut text = egui::RichText::new(label).size(11.0);
            if on {
                text = text.color(Color32::WHITE);
            }
            let r = ui.add(egui::Button::new(text).selected(on));
            if r.clicked() && !on {
                *value = *val;
                changed = true;
            }
            if r.hovered() {
                hovered = Some(r.rect);
            }
        }
        // The segments touch, so the next one's fill covers the hovered one's
        // right edge: paint its border again, over all of them.
        if let Some(r) = hovered {
            let stroke = ui.visuals().widgets.hovered.bg_stroke;
            ui.painter()
                .rect_stroke(r, 0.0, stroke, egui::StrokeKind::Middle);
        }
    });
    changed
}

/// A painted close cross (the fonts lack `✕`), framed only while hovered.
pub(crate) fn close_button(ui: &mut egui::Ui) -> egui::Response {
    icon_button(ui, Icon::Close, None, true, ICON_SMALL)
}

/// A painted pen (rename), framed only while hovered like [`close_button`].
pub(crate) fn edit_button(ui: &mut egui::Ui) -> egui::Response {
    icon_button(ui, Icon::Edit, None, true, ICON_SMALL)
}

/// A panel's move button, framed only while hovered like [`close_button`]:
/// a grid with one cell filled (into the view), or, `docked`, a box with an
/// arrow leaving it (back to a window).
pub(crate) fn dock_button(ui: &mut egui::Ui, docked: bool) -> egui::Response {
    let icon = if docked { Icon::Undock } else { Icon::Dock };
    icon_button(ui, icon, None, true, ICON_SMALL)
}

#[derive(Clone, Copy)]
enum Icon {
    /// A 2x2 grid with one cell filled (move a panel into the view); framed
    /// only while hovered.
    Dock,
    /// [`Icon::PopOut`], framed only while hovered (move a panel back out).
    Undock,
    /// A pen (rename); framed only while hovered.
    Edit,
    Reset,
    PopOut,
    /// A trash can (remove a point).
    Remove,
    /// A cross (close the editor); framed only while hovered.
    Close,
}

/// The header's icon buttons, and the table's.
const ICON_BTN: Vec2 = Vec2::new(24.0, 20.0);
const ICON_SMALL: Vec2 = Vec2::new(20.0, 20.0);

/// A small icon button, painted (the default fonts lack ↺ / ↗ / 🗑). `on` is
/// `Some` for one that toggles ([`Icon::PopOut`]), drawn as every toggle is.
fn icon_button(
    ui: &mut egui::Ui,
    icon: Icon,
    on: Option<bool>,
    enabled: bool,
    size: Vec2,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let resp = if enabled {
        resp
    } else {
        resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
    };
    let resp = if enabled {
        resp
    } else {
        // A disabled button reports no clicks.
        ui.interact(rect, resp.id.with("disabled"), Sense::hover())
    };
    let hovered = enabled && resp.hovered();
    let (fill, border) = if hovered {
        (
            Color32::from_rgb(0x3a, 0x3a, 0x3a),
            Color32::from_rgb(0x55, 0x55, 0x55),
        )
    } else {
        (
            Color32::from_rgb(0x2e, 0x2e, 0x2e),
            Color32::from_rgb(0x47, 0x47, 0x47),
        )
    };
    let p = ui.painter();
    let toggled = on.map(|on| crate::app::toggle::paint(p, rect, on, hovered, false));
    if toggled.is_none()
        && (!matches!(icon, Icon::Close | Icon::Edit | Icon::Dock | Icon::Undock) || hovered)
    {
        p.rect(
            rect,
            0.0,
            fill,
            Stroke::new(1.0_f32, border),
            egui::StrokeKind::Middle,
        );
    }
    let ink = if !enabled {
        Color32::from_gray(90)
    } else {
        toggled.unwrap_or(Color32::from_gray(0xcf))
    };
    let s = Stroke::new(1.3_f32, ink);
    let c = rect.center();
    match icon {
        Icon::Reset => {
            // An open circle with an arrowhead at its start.
            let r = 5.0;
            let pts: Vec<Pos2> = (0..=20)
                .map(|k| {
                    let a = std::f32::consts::PI * (0.75 + 1.5 * k as f32 / 20.0);
                    c + Vec2::new(a.cos(), -a.sin()) * r
                })
                .collect();
            let head = pts[0];
            p.add(egui::Shape::line(pts, s));
            p.add(egui::Shape::convex_polygon(
                vec![
                    head + Vec2::new(-3.0, -2.5),
                    head + Vec2::new(2.5, -2.5),
                    head + Vec2::new(0.0, 2.5),
                ],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Dock => {
            let b = Rect::from_center_size(c, Vec2::splat(10.0));
            p.rect_stroke(b, 0.0, s, egui::StrokeKind::Middle);
            p.line_segment([Pos2::new(c.x, b.top()), Pos2::new(c.x, b.bottom())], s);
            p.line_segment([Pos2::new(b.left(), c.y), Pos2::new(b.right(), c.y)], s);
            p.rect_filled(Rect::from_min_max(c, b.max), 0.0, ink);
        }
        Icon::PopOut | Icon::Undock => {
            // A box with an arrow leaving its top-right corner.
            let b = Rect::from_center_size(c + Vec2::new(-1.0, 1.0), Vec2::splat(9.0));
            p.line_segment([b.left_top(), Pos2::new(b.center().x, b.top())], s);
            p.line_segment([b.left_top(), b.left_bottom()], s);
            p.line_segment([b.left_bottom(), b.right_bottom()], s);
            p.line_segment([b.right_bottom(), Pos2::new(b.right(), b.center().y)], s);
            let tip = c + Vec2::new(5.0, -5.0);
            p.line_segment([c + Vec2::new(-0.5, 0.5), tip], s);
            p.line_segment([tip, tip + Vec2::new(-4.0, 0.0)], s);
            p.line_segment([tip, tip + Vec2::new(0.0, 4.0)], s);
        }
        Icon::Edit => {
            // A pen lying bottom-left to top-right: a slim barrel, a cap line
            // near its top end and a pointed nib at the bottom.
            let along = Vec2::new(1.0, -1.0).normalized();
            let across = Vec2::new(along.y, -along.x) * 1.8;
            let nib = c + Vec2::new(-5.0, 5.0);
            let base = nib + along * 3.0;
            let top = c + Vec2::new(4.5, -4.5);
            p.add(egui::Shape::closed_line(
                vec![base + across, top + across, top - across, base - across],
                s,
            ));
            let cap = top - along * 2.5;
            p.line_segment([cap + across, cap - across], s);
            p.add(egui::Shape::convex_polygon(
                vec![base + across, nib, base - across],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Close => {
            let d = 4.0;
            p.line_segment([c + Vec2::new(-d, -d), c + Vec2::new(d, d)], s);
            p.line_segment([c + Vec2::new(-d, d), c + Vec2::new(d, -d)], s);
        }
        Icon::Remove => {
            // A trash can: lid with a handle, a tapered body with two ribs.
            let lid = c.y - 3.5;
            p.line_segment([Pos2::new(c.x - 4.5, lid), Pos2::new(c.x + 4.5, lid)], s);
            p.line_segment(
                [
                    Pos2::new(c.x - 1.5, lid - 1.5),
                    Pos2::new(c.x + 1.5, lid - 1.5),
                ],
                s,
            );
            let body = vec![
                Pos2::new(c.x - 3.5, lid + 1.5),
                Pos2::new(c.x - 2.8, c.y + 5.0),
                Pos2::new(c.x + 2.8, c.y + 5.0),
                Pos2::new(c.x + 3.5, lid + 1.5),
            ];
            p.add(egui::Shape::line(body, s));
            for dx in [-1.2, 1.2] {
                p.line_segment(
                    [
                        Pos2::new(c.x + dx, lid + 3.0),
                        Pos2::new(c.x + dx, c.y + 3.5),
                    ],
                    Stroke::new(1.0_f32, ink),
                );
            }
        }
    }
    resp
}
