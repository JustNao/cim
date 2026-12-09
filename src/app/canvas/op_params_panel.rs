//! The operator-parameters panel: opened by the ⚙ right of an operator's
//! **Preset** row in the Transformations panel — under an operator tone
//! (LUT_ALPHA / Boost) or under the Details toggle, for any operator whose
//! library exports parameters (`draw_op_preset_row`, which also switches
//! presets without opening the panel) — and docked to the
//! Transformations panel's right edge, like the export preview to the Export
//! panel. A preset dropdown — the library's presets, then the user's own (
//! a pen to rename, a cross to delete) — picks a starting point, and every parameter is listed
//! below it to edit. It follows the selected pane and writes its effective
//! Visualization set, so it rides the tone sync like every other tone option.
//!
//! **Edits commit on release.** Every parameter is a construction parameter, so
//! each committed value set builds a fresh heavy C++ instance; a slider drag is
//! held in [`OpPanel::draft`] and only interned and written to the pane when it
//! is released (or a typed value is confirmed).

use crate::app::*;
use crate::imageproc::Op;
use crate::op_params::{self, Origin, Schema, Sel, Shape, Values};

/// The panel's width (it is an `Area`, so it is exactly this wide).
const PANEL_W: f32 = 320.0;

/// A parameter holding more numbers than this (a matrix, a long table) is
/// folded to a one-line summary until shown: too big to edit faithfully in the
/// panel, and it would bury the parameters around it.
const FOLD_OVER: usize = 6;

/// The width of one number of a per-element (`Rows`) parameter, so its rows and
/// its column names line up.
const COL_W: f32 = 64.0;

/// The panel's state on [`CimApp`].
#[derive(Default)]
pub(crate) struct OpPanel {
    /// Which operator the panel is open for (each ⚙ toggles its own), `None`
    /// when closed. A tone operator stands for "the pane's operator tone", so
    /// the panel follows a switch between LUT_ALPHA and Boost ([`PanelFor`]).
    open: Option<PanelFor>,
    /// Values being dragged / typed, not yet committed: `(pane id, op, values)`.
    draft: Option<(u64, Op, Values)>,
    /// The user preset being renamed and its edit buffer (the field under the
    /// preset picker).
    rename: Option<(u64, String)>,
    /// The "Save as" name field, while it is open.
    save_name: Option<String>,
    /// A field just opened (rename or Save as) and should take the focus once.
    focus: bool,
    /// The width the parameter list measured last frame, which the panel grows
    /// to (never below `PANEL_W`) so a long list parameter fits on its row.
    list_w: f32,
    /// The large parameters (over [`FOLD_OVER`] numbers) the user unfolded,
    /// as `(operator id, key)` — folded by default, for the session.
    unfolded: std::collections::HashSet<(&'static str, String)>,
}

/// What the parameters panel is open for: the pane's operator tone, or its
/// Details stage. Two at most, since a pane runs one tone operator and Details.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum PanelFor {
    Tone,
    Details,
}

impl PanelFor {
    /// The ⚙ of `op` is for this.
    pub(crate) fn of(op: Op) -> Self {
        match op {
            Op::Details => PanelFor::Details,
            Op::LutAlpha | Op::Boost => PanelFor::Tone,
        }
    }
}

/// The operator a tone runs, when it is one with tunable parameters.
pub(crate) fn tunable_op(contrast: ContrastMode) -> Option<Op> {
    match contrast {
        ContrastMode::LutAlpha => Some(Op::LutAlpha),
        ContrastMode::Boost => Some(Op::Boost),
        _ => None,
    }
}

/// The values a selection stands for, else the library default preset's.
fn sel_values(sel: Option<Sel>, schema: &Schema) -> Values {
    sel.and_then(|s| op_params::get(s.values))
        .filter(|v| schema.fits(v))
        .map_or_else(|| schema.default_values().clone(), |v| (*v).clone())
}

/// The selection storing `values` (from `origin`). The library default preset,
/// untouched, is no selection at all, so the pane builds through plain
/// `create` exactly as before.
fn make_sel(schema: &Schema, values: &Values, origin: Origin) -> Option<Sel> {
    (origin != Origin::Library(schema.default) || values != schema.default_values()).then(|| Sel {
        values: op_params::intern(values),
        origin,
    })
}

/// A library preset's name in the dropdowns, its default marked.
fn library_label(schema: &Schema, i: usize) -> String {
    let name = &schema.presets[i].name;
    if i == schema.default {
        t!("op_params.default_preset", name = name).into_owned()
    } else {
        name.clone()
    }
}

impl CimApp {
    /// The values pane `idx` builds `op` with: its selection's, else the
    /// library default preset's.
    fn op_values(&self, idx: usize, op: Op, schema: &Schema) -> Values {
        sel_values(self.visual(idx).tone.op_params.get(op), schema)
    }

    /// The named preset a selection from `origin` is written against in the
    /// view command (`--op-params N=OP[NAME]:…`): its name and values. `None`
    /// for the library default — written as what differs from it, unnamed —
    /// for a deleted user preset, and for a user preset named like one of the
    /// library's, which the replay would take for the library's.
    pub(crate) fn op_preset_base(
        &self,
        op: Op,
        schema: &Schema,
        origin: Origin,
    ) -> Option<(String, Values)> {
        match origin {
            Origin::Library(k) if k == schema.default => None,
            Origin::Library(k) => schema
                .presets
                .get(k)
                .map(|p| (p.name.clone(), p.values.clone())),
            Origin::User(id) => {
                let p = self.op_presets.find(op.id(), id)?;
                if schema.presets.iter().any(|l| l.name == p.name) {
                    return None;
                }
                Some((p.name.clone(), op_params::from_keys(schema, &p.params)))
            }
        }
    }

    /// The values a preset origin stands for (`None` for a deleted user preset).
    fn origin_values(&self, op: Op, schema: &Schema, origin: Origin) -> Option<Values> {
        match origin {
            Origin::Library(i) => schema.presets.get(i).map(|p| p.values.clone()),
            Origin::User(id) => self
                .op_presets
                .find(op.id(), id)
                .map(|p| op_params::from_keys(schema, &p.params)),
        }
    }

    /// Write `values` (from `origin`) as pane `idx`'s selection for `op`. The
    /// library default preset, untouched, is stored as no selection at all, so
    /// the pane builds through plain `create` exactly as before.
    fn set_op_values(
        &mut self,
        idx: usize,
        op: Op,
        schema: &Schema,
        values: &Values,
        origin: Origin,
    ) {
        let sel = make_sel(schema, values, origin);
        self.visual_mut(idx).tone.op_params.set(op, sel);
    }

    /// The **Preset** row the Transformations panel shows under an operator
    /// tone (a `Grid` row, like Clip): the preset dropdown — the library's,
    /// then the user's — so a preset is one click away, and right of it the ⚙
    /// that opens the full parameters panel (editing, Save as, rename, delete).
    /// Edits `tone`, the panel's working copy, which its writeback stores.
    pub(crate) fn draw_op_preset_row(
        &mut self,
        ui: &mut egui::Ui,
        pane_id: u64,
        op: Op,
        tone: &mut ToneOptions,
    ) {
        let schema = crate::imageproc::schema(op);
        ui.label(t!("op_params.preset"));
        ui.horizontal(|ui| {
            if let Some(schema) = &schema {
                let sel = tone.op_params.get(op);
                let origin = sel.map_or(Origin::Library(schema.default), |s| s.origin);
                let values = sel_values(sel, schema);
                let modified = self
                    .origin_values(op, schema, origin)
                    .is_none_or(|v| v != values);
                let mut pick: Option<(Origin, Values)> = None;
                egui::ComboBox::from_id_salt(("opt_op_preset", pane_id, op.id()))
                    .selected_text(self.preset_label(op, schema, origin, modified))
                    .width(130.0)
                    .show_ui(ui, |ui| {
                        for (i, p) in schema.presets.iter().enumerate() {
                            if ui
                                .selectable_label(
                                    origin == Origin::Library(i) && !modified,
                                    library_label(schema, i),
                                )
                                .clicked()
                            {
                                pick = Some((Origin::Library(i), p.values.clone()));
                            }
                        }
                        let users = self.op_presets.of(op.id());
                        if !users.is_empty() {
                            ui.separator();
                            ui.weak(t!("op_params.user_presets"));
                        }
                        for p in users {
                            if ui
                                .selectable_label(
                                    origin == Origin::User(p.id) && !modified,
                                    &p.name,
                                )
                                .clicked()
                            {
                                pick = Some((
                                    Origin::User(p.id),
                                    op_params::from_keys(schema, &p.params),
                                ));
                            }
                        }
                    });
                if let Some((o, v)) = pick {
                    // A pick replaces whatever the panel was mid-edit on.
                    self.op_panel.draft = None;
                    tone.op_params.set(op, make_sel(schema, &v, o));
                }
            }
            if ui
                .add_enabled(
                    schema.is_some(),
                    egui::Button::new("⚙").selected(self.op_panel.open == Some(PanelFor::of(op))),
                )
                .on_hover_text(t!("op_params.open_hover", op = op.name()))
                .on_disabled_hover_text(t!("op_params.unavailable", op = op.name()))
                .clicked()
            {
                let want = PanelFor::of(op);
                self.op_panel.open = (self.op_panel.open != Some(want)).then_some(want);
            }
        });
        ui.end_row();
    }

    /// The preset dropdown's caption: the origin's name, marked when the values
    /// have been edited away from it.
    fn preset_label(&self, op: Op, schema: &Schema, origin: Origin, modified: bool) -> String {
        let name = match origin {
            Origin::Library(i) => schema.presets.get(i).map(|p| p.name.clone()),
            Origin::User(id) => self.op_presets.find(op.id(), id).map(|p| p.name.clone()),
        }
        .unwrap_or_else(|| t!("op_params.custom").into_owned());
        if modified {
            t!("op_params.modified", name = name).into_owned()
        } else {
            name
        }
    }

    /// Save the user presets, noting a failure in the status line.
    fn save_op_presets(&mut self) {
        if let Err(e) = self.op_presets.save() {
            self.status.set(t!("op_params.save_failed", err = e));
        }
    }

    /// The operator the open panel edits on pane `idx`: the pane's operator
    /// tone, or Details while the pane runs it. `None` when closed, or when
    /// what it was opened for no longer runs (it reappears if it does again).
    fn panel_op(&self, idx: usize) -> Option<Op> {
        let v = self.visual(idx);
        match self.op_panel.open? {
            PanelFor::Tone => tunable_op(v.contrast),
            PanelFor::Details => {
                (v.details && v.contrast != ContrastMode::Raw).then_some(Op::Details)
            }
        }
    }

    /// Whether the panel shows for pane `idx`: open, for an operator that
    /// runs there and has parameters.
    pub(in crate::app) fn op_panel_shown(&self, idx: usize) -> bool {
        self.panel_op(idx)
            .is_some_and(|op| crate::imageproc::schema(op).is_some())
    }

    /// Draw the panel docked beside the Transformations panel (`panel`) for
    /// pane `idx`, when it is open and the operator it is for has parameters.
    /// Returns the panel's rect when it was drawn.
    pub(crate) fn draw_op_params_window(
        &mut self,
        ctx: &egui::Context,
        panel: Rect,
        idx: usize,
    ) -> Option<Rect> {
        let op = self.panel_op(idx)?;
        let schema = crate::imageproc::schema(op)?;
        let width = PANEL_W.max(self.op_panel.list_w);
        if let Some(cell) = self.panel_placed(ctx, PanelKind::OpParams) {
            show_docked(ctx, PanelKind::OpParams, cell, None, |ui| {
                ui.set_width(width);
                self.draw_op_params(ui, idx, op, &schema);
            });
            // In the view: nothing for the LUT editor to dock beside.
            return None;
        }
        let id = Id::unique("op_params_panel");
        let r = self
            .side_area(PanelKind::OpParams, id, dock_beside(ctx, panel, width))
            .show(ctx, |ui| {
                egui::Frame::window(ui.style()).show(ui, |ui| {
                    ui.set_width(width);
                    self.draw_op_params(ui, idx, op, &schema);
                });
            });
        self.side_dragged(PanelKind::OpParams, &r.response);
        // Dragged away, it is no longer beside the panel for the LUT editor
        // to dock beside.
        self.side_attached(PanelKind::OpParams)
            .then_some(r.response.rect)
    }

    fn draw_op_params(&mut self, ui: &mut egui::Ui, idx: usize, op: Op, schema: &Schema) {
        let pane_id = self.panes[idx].id;
        let committed = self.op_values(idx, op, schema);
        let sel = self.visual(idx).tone.op_params.get(op);
        let origin = sel.map_or(Origin::Library(schema.default), |s| s.origin);
        // A draft belongs to one pane and operator; drop one left over from
        // another (the selection moved, or the tone changed).
        if self
            .op_panel
            .draft
            .as_ref()
            .is_some_and(|(p, o, v)| (*p, *o) != (pane_id, op) || v.len() != schema.params.len())
        {
            self.op_panel.draft = None;
        }
        let mut values = self
            .op_panel
            .draft
            .as_ref()
            .map_or_else(|| committed.clone(), |d| d.2.clone());

        // ---- Header: title + close ----------------------------------------
        ui.horizontal(|ui| {
            ui.strong(t!("op_params.title", op = op.name()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if super::hist_lut::close_button(ui)
                    .on_hover_text(t!("op_params.close"))
                    .clicked()
                {
                    self.op_panel.open = None;
                }
                self.dock_toggle_button(ui, PanelKind::OpParams);
            });
        });
        ui.separator();

        // ---- Preset picker -------------------------------------------------
        let modified = self
            .origin_values(op, schema, origin)
            .is_none_or(|v| v != values);
        let shown = self.preset_label(op, schema, origin, modified);
        let mut pick: Option<(Origin, Values)> = None;
        let mut delete: Option<u64> = None;
        let mut rename_done: Option<(u64, String)> = None;
        ui.horizontal(|ui| {
            ui.label(t!("op_params.preset"));
            egui::ComboBox::from_id_salt(("op_preset", pane_id, op.id()))
                .selected_text(shown)
                .width(PANEL_W - 140.0)
                .show_ui(ui, |ui| {
                    for (i, p) in schema.presets.iter().enumerate() {
                        if ui
                            .selectable_label(
                                origin == Origin::Library(i) && !modified,
                                library_label(schema, i),
                            )
                            .clicked()
                        {
                            pick = Some((Origin::Library(i), p.values.clone()));
                        }
                    }
                    let users = self.op_presets.of(op.id()).to_vec();
                    if !users.is_empty() {
                        ui.separator();
                        ui.weak(t!("op_params.user_presets"));
                    }
                    for p in users {
                        ui.horizontal(|ui| {
                            if ui
                                .selectable_label(
                                    origin == Origin::User(p.id) && !modified,
                                    &p.name,
                                )
                                .clicked()
                            {
                                pick = Some((
                                    Origin::User(p.id),
                                    op_params::from_keys(schema, &p.params),
                                ));
                            }
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if super::hist_lut::close_button(ui)
                                        .on_hover_text(t!("op_params.delete_hover"))
                                        .clicked()
                                    {
                                        delete = Some(p.id);
                                    }
                                    if super::hist_lut::edit_button(ui)
                                        .on_hover_text(t!("op_params.rename_hover"))
                                        .clicked()
                                    {
                                        self.op_panel.rename = Some((p.id, p.name.clone()));
                                        self.op_panel.save_name = None;
                                        self.op_panel.focus = true;
                                    }
                                },
                            );
                        });
                    }
                });
            if ui
                .button(t!("op_params.reset"))
                .on_hover_text(t!("op_params.reset_hover"))
                .clicked()
            {
                pick = Some((
                    Origin::Library(schema.default),
                    schema.default_values().clone(),
                ));
            }
        });
        // Renaming a user preset: its name in a field under the picker (a combo
        // closes on any click inside it, so the field can't live in the list).
        if self.op_panel.rename.is_some() {
            ui.horizontal(|ui| {
                ui.label(t!("op_params.rename"));
                let buf = &mut self.op_panel.rename.as_mut().unwrap().1;
                let r = ui.add(egui::TextEdit::singleline(buf).desired_width(PANEL_W - 110.0));
                if std::mem::take(&mut self.op_panel.focus) {
                    r.request_focus();
                }
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.op_panel.rename = None;
                } else if r.lost_focus() {
                    rename_done = self.op_panel.rename.take();
                }
            });
        }
        if let Some((id, name)) = rename_done {
            let name = name.trim().to_string();
            if !name.is_empty() {
                self.op_presets.rename(op.id(), id, name);
                self.save_op_presets();
            }
        }
        if let Some(id) = delete {
            self.op_presets.delete(op.id(), id);
            self.save_op_presets();
        }
        if let Some((o, v)) = pick {
            self.op_panel.draft = None;
            self.set_op_values(idx, op, schema, &v, o);
            values = v;
        }

        // ---- Save as -------------------------------------------------------
        ui.horizontal(|ui| match &mut self.op_panel.save_name {
            None => {
                if ui
                    .button(t!("op_params.save_as"))
                    .on_hover_text(t!("op_params.save_as_hover"))
                    .clicked()
                {
                    self.op_panel.save_name = Some(String::new());
                    self.op_panel.rename = None;
                    self.op_panel.focus = true;
                }
            }
            Some(name) => {
                let r = ui.add(
                    egui::TextEdit::singleline(name)
                        .hint_text(t!("op_params.name_hint"))
                        .desired_width(PANEL_W - 110.0),
                );
                if std::mem::take(&mut self.op_panel.focus) {
                    r.request_focus();
                }
                let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ok = ui.button(t!("op_params.save")).clicked();
                if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                    self.op_panel.save_name = None;
                } else if enter || ok {
                    let name = name.trim().to_string();
                    self.op_panel.save_name = None;
                    if !name.is_empty() {
                        let id =
                            self.op_presets
                                .add(op.id(), name, op_params::to_keys(schema, &values));
                        self.save_op_presets();
                        self.op_panel.draft = None;
                        self.set_op_values(idx, op, schema, &values, Origin::User(id));
                    }
                }
            }
        });
        ui.separator();

        // ---- Parameters ----------------------------------------------------
        let mut commit = false;
        let mut edited = false;
        let mut list_w = 0.0;
        // Every parameter, always: no scroll area, the panel is as tall as
        // its list (and as wide, below).
        ui.scope(|ui| {
            let grid = egui::Grid::new(("op_params_grid", pane_id, op.id()))
                .num_columns(2)
                .spacing([8.0, 4.0])
                .striped(true)
                .show(ui, |ui| {
                    for (i, p) in schema.params.iter().enumerate() {
                        let count = values[i].len() / p.width;
                        let more = p.resizable() && p.max_count.is_none_or(|m| count < m);
                        let fewer = p.resizable() && count > p.min_count;
                        let mut resize = None;
                        let key = ui.label(&p.key);
                        if let Some(range) = range_text(p) {
                            key.on_hover_text(range);
                        }
                        let fold_key = (op.id(), p.key.clone());
                        let big = values[i].len() > FOLD_OVER;
                        if big && !self.op_panel.unfolded.contains(&fold_key) {
                            // Folded: its size and a Show, nothing to edit.
                            ui.horizontal(|ui| {
                                ui.weak(match p.shape {
                                    Shape::Rows => {
                                        t!("op_params.folded_rows", rows = count, cols = p.width)
                                    }
                                    Shape::List => {
                                        t!("op_params.folded", n = values[i].len())
                                    }
                                });
                                if small(ui, &t!("op_params.show"), t!("op_params.show_hover")) {
                                    self.op_panel.unfolded.insert(fold_key);
                                }
                            });
                            ui.end_row();
                            continue;
                        }
                        if big {
                            // Unfolded: its Hide on a row of its own, above.
                            if small(ui, &t!("op_params.hide"), t!("op_params.hide_hover")) {
                                self.op_panel.unfolded.remove(&fold_key);
                            }
                            ui.end_row();
                            ui.label("");
                        }
                        match p.shape {
                            // One row: its numbers, then + / − when the length
                            // may change (the last number goes).
                            Shape::List => {
                                ui.horizontal(|ui| {
                                    for v in &mut values[i] {
                                        let r = ui.add(number(p, v));
                                        note_edit(&r, &mut edited, &mut commit);
                                    }
                                    if count == 0 {
                                        ui.weak(t!("op_params.empty"));
                                    }
                                    if fewer && small(ui, "−", t!("op_params.remove_last")) {
                                        resize = Some(count - 1);
                                    }
                                    if more && small(ui, "+", t!("op_params.add_one")) {
                                        resize = Some(count + 1);
                                    }
                                });
                                ui.end_row();
                            }
                            // A head row (column names, +), then one row per
                            // element, each with its − when one may go.
                            Shape::Rows => {
                                let h = ui.spacing().interact_size.y;
                                let mut remove = None;
                                ui.horizontal(|ui| {
                                    for name in &p.col_names {
                                        ui.add_sized(
                                            [COL_W, h],
                                            egui::Label::new(egui::RichText::new(name).weak()),
                                        );
                                    }
                                    if count == 0 {
                                        ui.weak(t!("op_params.empty"));
                                    }
                                    if more && small(ui, "+", t!("op_params.add_row")) {
                                        resize = Some(count + 1);
                                    }
                                });
                                ui.end_row();
                                for (e, elem) in values[i].chunks_mut(p.width).enumerate() {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.weak((e + 1).to_string());
                                        },
                                    );
                                    ui.horizontal(|ui| {
                                        for v in elem {
                                            let r = ui.add_sized([COL_W, h], number(p, v));
                                            note_edit(&r, &mut edited, &mut commit);
                                        }
                                        if fewer && small(ui, "−", t!("op_params.remove_row")) {
                                            remove = Some(e);
                                        }
                                    });
                                    ui.end_row();
                                }
                                if let Some(e) = remove {
                                    values[i].drain(e * p.width..(e + 1) * p.width);
                                    commit = true;
                                }
                            }
                        }
                        if let Some(n) = resize {
                            values[i] = schema.resize(i, std::mem::take(&mut values[i]), n);
                            commit = true;
                        }
                    }
                });
            // The list sizes itself to its rows; the panel follows (next
            // frame).
            list_w = grid.response.rect.width();
        });
        if (list_w - self.op_panel.list_w).abs() > 0.5 {
            self.op_panel.list_w = list_w;
            ui.ctx().request_repaint();
        }
        // Clamp every number, and resize a driven parameter to its driver — live,
        // so dragging `window_count` adds and drops `windows` rows as it goes.
        values = schema.normalize(values);
        if edited {
            self.op_panel.draft = Some((pane_id, op, values.clone()));
        }
        if commit {
            self.op_panel.draft = None;
            if values != committed {
                self.set_op_values(idx, op, schema, &values, origin);
            }
        }
    }
}

/// A parameter's bounds for its key's hover, or `None` when it has none.
fn range_text(p: &op_params::ParamInfo) -> Option<String> {
    match (p.min.is_finite(), p.max.is_finite()) {
        (true, true) => Some(t!("op_params.range", min = p.min, max = p.max).into_owned()),
        (true, false) => Some(t!("op_params.range_min", min = p.min).into_owned()),
        (false, true) => Some(t!("op_params.range_max", max = p.max).into_owned()),
        (false, false) => None,
    }
}

/// The editor of one number of `p`: bounded, and whole for an int.
fn number<'a>(p: &op_params::ParamInfo, v: &'a mut f64) -> egui::DragValue<'a> {
    let lo = if p.min.is_finite() {
        p.min
    } else {
        f64::NEG_INFINITY
    };
    let hi = if p.max.is_finite() {
        p.max
    } else {
        f64::INFINITY
    };
    let speed = if p.int {
        0.25
    } else if p.min.is_finite() && p.max.is_finite() {
        (p.max - p.min) / 500.0
    } else {
        (v.abs() / 100.0).max(0.001)
    };
    let drag = egui::DragValue::new(v).speed(speed).range(lo..=hi);
    if p.int {
        drag.fixed_decimals(0)
    } else {
        drag
    }
}

/// Record a number editor's response: `edited` on any change (the draft), and
/// `commit` once a drag is released, a typed value confirmed, or a one-off
/// change (arrow key) made outside a drag or an edit.
fn note_edit(r: &egui::Response, edited: &mut bool, commit: &mut bool) {
    if r.changed() {
        *edited = true;
    }
    if r.drag_stopped() || r.lost_focus() || (r.changed() && !r.dragged() && !r.has_focus()) {
        *commit = true;
    }
}

/// A + / − button with its hover; whether it was clicked.
fn small(ui: &mut egui::Ui, label: &str, hover: std::borrow::Cow<'_, str>) -> bool {
    ui.button(label).on_hover_text(hover).clicked()
}
