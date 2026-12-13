//! The Help window: renders an **external** `help.md` (`help.fr.md` in French,
//! `help.md` when a language has none) so the documentation can be edited (or
//! replaced per deployment) without rebuilding cim.
//!
//! The file is looked for next to the executable first, then in the working
//! directory. It is read on the first open and re-read by the window's Reload
//! button, so editing it while cim runs needs no restart.
//!
//! Only a small, deliberate subset of Markdown is rendered (see
//! [`draw_markdown`]): `#`/`##`/`###` headings, `-`/`*` bullets (one nesting
//! level), fenced code blocks, `---` rules, `| a | b |` tables (the first
//! row a header, the `|---|` row under it skipped), and the inline `**bold**`,
//! `*italic*` and `` `code` `` spans. Anything else is shown as plain text
//! rather than silently dropped.

use super::*;

use eframe::egui::text::{LayoutJob, TextFormat};

/// Name of the document, resolved relative to the executable / working dir.
const HELP_FILE: &str = "help.md";

/// The document for UI language `lang`: `help.<lang>.md` (`help.fr.md`), the
/// English one being plain `help.md`.
fn help_file(lang: &str) -> String {
    if lang == "en" {
        HELP_FILE.to_owned()
    } else {
        format!("help.{lang}.md")
    }
}

/// Where to look for `name`, in order: beside the cim executable (how a
/// release is laid out, mirroring the `LIBS` folder), then the working
/// directory (how a `cargo run` from the repo finds the checked-in one).
fn candidates(name: &str) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| {
        let p = e.parent()?;
        Some(p.to_path_buf())
    }) {
        v.push(dir.join(name));
    }
    v.push(PathBuf::from(name));
    v
}

/// The help document in the UI's language (`lang`), falling back to the
/// English `help.md` when there is none in it; or an error naming every path
/// tried (so a missing file tells the user exactly where to put it).
pub(super) fn load(lang: &str) -> HelpDoc {
    let own = help_file(lang);
    let mut names = vec![own.clone()];
    if own != HELP_FILE {
        names.push(HELP_FILE.to_owned());
    }
    let paths: Vec<PathBuf> = names.iter().flat_map(|n| candidates(n)).collect();
    let text = paths.iter().find_map(|p| {
        let s = std::fs::read_to_string(p).ok()?;
        Some((p.file_name()?.to_string_lossy().into_owned(), s))
    });
    let text = text.ok_or_else(|| {
        let tried = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        t!("help.not_found", file = own, paths = tried).into_owned()
    });
    HelpDoc {
        lang: lang.to_owned(),
        text,
    }
}

/// The help document as read: for which UI language, and the file's name and
/// text (or why it couldn't be read).
pub(super) struct HelpDoc {
    pub lang: String,
    pub text: Result<(String, String), String>,
}

impl CimApp {
    /// Read the help document if it isn't yet, or was read for another
    /// language than the UI's now.
    pub(super) fn load_help(&mut self, again: bool) {
        let lang = rust_i18n::locale().to_string();
        if again || self.help_doc.as_ref().is_none_or(|d| d.lang != lang) {
            self.help_doc = Some(load(&lang));
        }
    }
}

impl CimApp {
    pub(super) fn draw_help(&mut self, ctx: &egui::Context) {
        // The language may have changed since it was read.
        self.load_help(false);
        let mut open = self.show_help;
        let mut dock = self.dock(ctx, PanelKind::Help, t!("help.title"));
        egui::Window::new(t!("help.title"))
            .fade_in(false)
            .fade_out(false)
            .default_pos(window_pos(ctx, 620.0))
            .resizable(true)
            .default_width(620.0)
            .default_height(560.0)
            .show_panel(ctx, &mut open, &mut dock, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .button(t!("help.reload"))
                        .on_hover_text(t!("help.reload_hover"))
                        .clicked()
                    {
                        self.load_help(true);
                    }
                    if let Some(Ok((file, _))) = self.help_doc.as_ref().map(|d| &d.text) {
                        ui.label(
                            egui::RichText::new(t!("help.source", file = file))
                                .weak()
                                .small(),
                        );
                    }
                });
                ui.separator();
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        // A document: its commands are worth copying.
                        ui.style_mut().interaction.selectable_labels = true;
                        match self.help_doc.as_ref().map(|d| &d.text) {
                            Some(Ok((_, md))) => draw_markdown(ui, md),
                            Some(Err(e)) => {
                                ui.colored_label(Color32::from_rgb(230, 120, 120), e);
                            }
                            None => {
                                ui.weak(t!("help.not_loaded"));
                            }
                        }
                    });
            });
        self.apply_dock(dock);
        self.show_help = open;
    }
}

/// Render the supported Markdown subset (see the module docs) into `ui`.
fn draw_markdown(ui: &mut egui::Ui, md: &str) {
    let body = ui.text_style_height(&egui::TextStyle::Body);
    let mut in_code = false;
    let mut code = String::new();
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut tables = 0;
    for line in md.lines() {
        let trimmed = line.trim_end();
        // A table's rows gather until a line that isn't one.
        if !in_code {
            if let Some(row) = table_row(trimmed) {
                if !row
                    .iter()
                    .all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':')))
                {
                    table.push(row);
                }
                continue;
            }
            if !table.is_empty() {
                draw_table(ui, &std::mem::take(&mut table), tables, body);
                tables += 1;
            }
        }
        if trimmed.trim_start().starts_with("```") {
            if in_code {
                code_block(ui, &code);
                code.clear();
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            code.push_str(trimmed);
            code.push('\n');
            continue;
        }
        let t = trimmed.trim_start();
        // Indented bullets keep one nesting level; deeper ones flatten to it.
        let indent = (trimmed.len() - t.len()) as f32;
        if t.is_empty() {
            ui.add_space(body * 0.4);
        } else if let Some(rest) = t.strip_prefix("### ") {
            heading(ui, rest, body * 1.05, body * 0.6);
        } else if let Some(rest) = t.strip_prefix("## ") {
            heading(ui, rest, body * 1.2, body * 0.8);
        } else if let Some(rest) = t.strip_prefix("# ") {
            heading(ui, rest, body * 1.45, body * 0.4);
        } else if t == "---" || t == "***" {
            ui.separator();
        } else if let Some(rest) = t
            .strip_prefix("- ")
            .or_else(|| t.strip_prefix("* "))
            .or_else(|| t.strip_prefix("+ "))
        {
            ui.horizontal_top(|ui| {
                ui.add_space(8.0 + if indent >= 2.0 { 16.0 } else { 0.0 });
                ui.label("•");
                ui.label(inline(ui, rest, body));
            });
        } else {
            ui.label(inline(ui, t, body));
        }
    }
    if in_code && !code.is_empty() {
        code_block(ui, &code);
    }
    if !table.is_empty() {
        draw_table(ui, &table, tables, body);
    }
}

/// A `| a | b |` line's cells, trimmed (`None` for any other line).
fn table_row(line: &str) -> Option<Vec<String>> {
    let inner = line.trim().strip_prefix('|')?.strip_suffix('|')?;
    Some(inner.split('|').map(|c| c.trim().to_owned()).collect())
}

/// A table: its first row a header, in bold; the rows striped.
fn draw_table(ui: &mut egui::Ui, rows: &[Vec<String>], n: usize, body: f32) {
    egui::Grid::new(("help_table", n))
        .striped(true)
        .spacing([16.0, 4.0])
        .show(ui, |ui| {
            for (i, row) in rows.iter().enumerate() {
                for cell in row {
                    let text = if i == 0 {
                        format!("**{cell}**")
                    } else {
                        cell.clone()
                    };
                    ui.label(inline(ui, &text, body));
                }
                ui.end_row();
            }
        });
    ui.add_space(body * 0.4);
}

fn heading(ui: &mut egui::Ui, text: &str, size: f32, space_above: f32) {
    ui.add_space(space_above);
    ui.label(
        egui::RichText::new(text)
            .size(size)
            .strong()
            .color(TEXT_BUTTON_HOVER),
    );
    ui.add_space(2.0);
}

fn code_block(ui: &mut egui::Ui, code: &str) {
    egui::Frame::NONE
        .fill(BAR_FILL)
        .inner_margin(6.0)
        .show(ui, |ui| {
            ui.label(egui::RichText::new(code.trim_end()).monospace());
        });
}

/// Lay out one line's inline spans — `**bold**`, `*italic*`, `` `code` `` — as a
/// single `LayoutJob`, so the mixed styles wrap as one paragraph rather than as
/// separate widgets.
fn inline(ui: &egui::Ui, text: &str, size: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = ui.available_width();
    let mut rest = text;
    // Plain run up to the next marker, then the marked span it introduces.
    while !rest.is_empty() {
        let next = rest
            .char_indices()
            .find(|&(_, c)| c == '*' || c == '`')
            .map(|(i, _)| i);
        let Some(start) = next else {
            push(&mut job, rest, size, false, false, false);
            break;
        };
        if start > 0 {
            push(&mut job, &rest[..start], size, false, false, false);
            rest = &rest[start..];
        }
        let (marker, bold, italic, code) = if rest.starts_with("**") {
            ("**", true, false, false)
        } else if rest.starts_with('`') {
            ("`", false, false, true)
        } else {
            ("*", false, true, false)
        };
        let after = &rest[marker.len()..];
        match after.find(marker) {
            Some(end) => {
                push(&mut job, &after[..end], size, bold, italic, code);
                rest = &after[end + marker.len()..];
            }
            // Unterminated marker: show it literally rather than swallowing the
            // rest of the line.
            None => {
                push(&mut job, rest, size, false, false, false);
                break;
            }
        }
    }
    job
}

fn push(job: &mut LayoutJob, text: &str, size: f32, bold: bool, italic: bool, code: bool) {
    if text.is_empty() {
        return;
    }
    let font = if code {
        FontId::monospace(size * 0.95)
    } else {
        FontId::proportional(size)
    };
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: font,
            color: if bold {
                TEXT_BUTTON_HOVER
            } else if code {
                Color32::from_rgb(200, 200, 150)
            } else {
                TEXT_DEFAULT
            },
            italics: italic,
            ..Default::default()
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The inline parser splits on markers and leaves unterminated ones literal
    /// (rather than swallowing the rest of the line).
    #[test]
    fn inline_spans_cover_the_whole_line() {
        let ctx = egui::Context::default();
        ctx.run_pass(Default::default(), |ctx| {
            egui::Area::new(egui::Id::unique("t")).show(ctx, |ui| {
                let job = inline(ui, "a **b** c `d` *e*", 14.0);
                assert_eq!(job.text, "a b c d e");
                let job = inline(ui, "unterminated **bold", 14.0);
                assert_eq!(job.text, "unterminated **bold");
                assert_eq!(table_row("| a | b c |").unwrap(), ["a", "b c"]);
                assert_eq!(table_row("|---|---|").unwrap(), ["---", "---"]);
                assert!(table_row("- a | b").is_none());
                assert_eq!(help_file("en"), "help.md");
                assert_eq!(help_file("fr"), "help.fr.md");
            });
        })
        .textures_delta
        .clear();
    }
}
