//! The Group Export panel: every group of the active document with a box that marks it for
//! export, and for a marked group its file name, format and folder, an Export button and a
//! button that forgets its settings. Export All writes every marked group in one go.
//!
//! The settings are the layer's (`layer.groupExport.set`), so they are saved in the PSD and
//! undo like any edit; the panel only reads the document and runs the commands.

use craft::behavior::IconId;
use craft::ui::buttons::{Button, IconButton};
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Entry, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::Text;
use craft::ui::layout_components::Row;
use craft::ui::pickers::Select;
use craft::ui::runtime::env::Label;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use photocraft_engine::group_export_cmds::{self as gx, Target};
use serde_json::{Value, json};

use crate::PhotocraftApp;

const SET: &str = "layer.groupExport.set";
const RUN: &str = "file.export.groupExport";

/// One group as the panel shows it.
struct Shown {
    id: u64,
    name: String,
    depth: usize,
    target: Option<Target>,
    /// Where the file goes, or why it can't be found yet.
    file: String,
}

fn shown(app: &PhotocraftApp) -> Option<(Vec<Shown>, Option<String>)> {
    let st = app.session.active()?;
    let doc_name = st.path.clone().unwrap_or_else(|| st.doc.name.clone());
    let rows = st
        .doc
        .walk()
        .into_iter()
        .filter(|(_, _, l)| l.is_group() || l.xmp.is_some())
        .filter_map(|(path, _, l)| {
            let target = gx::read(l.xmp.as_deref());
            if !l.is_group() && target.is_none() {
                return None;
            }
            let file = target.as_ref().map_or_else(String::new, |t| {
                let name = gx::file_name(t, &doc_name, &l.name);
                match gx::resolve_folder(&t.folder, st.path.as_deref()) {
                    Some(dir) => dir.join(name).to_string_lossy().into_owned(),
                    None => format!("{name} — {}", tl!("save the document first, or choose a folder")),
                }
            });
            Some(Shown { id: l.id.0, name: l.name.clone(), depth: path.len().saturating_sub(1), target, file })
        })
        .collect();
    Some((rows, st.path.clone()))
}

/// `picked` written beneath the document's folder when it is inside it, so the PSD and its
/// exports can move together; otherwise as picked.
fn relative_to_document(picked: &str, doc_path: Option<&str>) -> String {
    let Some(base) = doc_path.and_then(|p| std::path::Path::new(p).parent()) else { return picked.to_string() };
    match std::path::Path::new(picked).strip_prefix(base) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => picked.to_string(),
    }
}

/// Run an export and say what it wrote in the status bar.
fn export(app: &mut PhotocraftApp, params: Value) {
    let Ok(r) = app.run(RUN, params) else { return };
    let written = r["files"].as_array().map_or(0, Vec::len);
    let failed: Vec<String> = r["errors"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|e| format!("{}: {}", e["name"].as_str().unwrap_or(""), e["error"].as_str().unwrap_or("")))
        .collect();
    if failed.is_empty() {
        app.ui.status = tl!("Exported {n} file(s)").replace("{n}", &written.to_string());
        app.ui.status_error = false;
    } else {
        app.ui.status = format!("{} {}", tl!("Exported {n} file(s); failed:").replace("{n}", &written.to_string()), failed.join("; "));
        app.ui.status_error = true;
    }
}

pub(crate) fn panel(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let Some((rows, doc_path)) = shown(app) else {
        Text::new(Label::from(tl!("Open a document to export its groups"))).role(TypeRole::Caption).show(ui);
        return;
    };
    if rows.is_empty() {
        Text::new(Label::from(tl!("This document has no groups. Group layers to export them as files."))).role(TypeRole::Caption).show(ui);
        return;
    }
    let formats: Vec<Entry<&'static str>> = gx::FORMATS.iter().map(|(ext, label)| Entry::new(*ext, (*label).to_string())).collect();
    let any_enabled = rows.iter().any(|r| r.target.as_ref().is_some_and(|t| t.enabled));
    for row in &rows {
        let id = row.id;
        ui.push_id(("group-export", id), |ui| {
            ui.horizontal(|ui| {
                ui.add_space(row.depth as f32 * 12.0);
                let marked = row.target.as_ref().is_some_and(|t| t.enabled);
                let out = Checkbox::new(Bind::given(marked)).label(row.name.clone()).show(ui);
                if let Some(on) = out.value().copied()
                    && on != marked
                {
                    let _ = app.run(SET, json!({"layer": id, "enabled": on}));
                }
            });
            let Some(t) = row.target.clone() else { return };
            ui.indent("settings", |ui| {
                let name = TextField::new(Label::from(tl!("File name")), Bind::given(t.name.clone()))
                    .placeholder(Label::from(gx::DEFAULT_NAME))
                    .id_salt("name")
                    .show(ui);
                for event in name.events.iter() {
                    if let Some(value) = event.landed()
                        && *value != t.name
                    {
                        let _ = app.run(SET, json!({"layer": id, "name": value}));
                    }
                }
                Text::new(Label::from(tl!("{doc} = document name, {layer} = group name"))).role(TypeRole::Caption).show(ui);
                Row::new().show(ui, |ui, _| {
                    let current = gx::FORMATS.iter().map(|(ext, _)| *ext).find(|ext| *ext == t.format).unwrap_or("png");
                    let picked = Select::new(tl!("Format").to_string(), Bind::given(current), &formats).id_salt("format").show(ui);
                    if let Some(f) = picked.value().copied()
                        && f != current
                    {
                        let _ = app.run(SET, json!({"layer": id, "format": f}));
                    }
                });
                Row::new().show(ui, |ui, _| {
                    let folder = TextField::new(Label::from(tl!("Folder")), Bind::given(t.folder.clone()))
                        .placeholder(Label::from(tl!("Same folder as the document")))
                        .id_salt("folder")
                        .show(ui);
                    for event in folder.events.iter() {
                        if let Some(value) = event.landed()
                            && *value != t.folder
                        {
                            let _ = app.run(SET, json!({"layer": id, "folder": value}));
                        }
                    }
                    if IconButton::new(IconId::new("folder_open")).label(Label::from(tl!("Choose Folder…"))).show(ui).clicked() {
                        let doc_path = doc_path.clone();
                        let _ = app.ask_folder(move |app, picked| {
                            let folder = relative_to_document(&picked, doc_path.as_deref());
                            app.run(SET, json!({"layer": id, "folder": folder}))
                        });
                    }
                });
                Text::new(Label::from(row.file.clone())).role(TypeRole::Caption).show(ui);
                Row::new().show(ui, |ui, _| {
                    if Button::new(tl!("Export")).show(ui).clicked() {
                        export(app, json!({"layers": [id]}));
                    }
                    if IconButton::new(IconId::new("trash")).label(Label::from(tl!("Forget export settings"))).show(ui).clicked() {
                        let _ = app.run(SET, json!({"layer": id, "clear": true}));
                    }
                });
            });
            ui.separator();
        });
    }
    if Button::new(tl!("Export All")).enabled(any_enabled).show(ui).clicked() {
        export(app, json!({}));
    }
}

#[cfg(test)]
mod tests {
    use super::relative_to_document;

    #[test]
    fn a_folder_inside_the_documents_folder_is_kept_relative() {
        let doc = if cfg!(windows) { "C:\\work\\rock.psd" } else { "/work/rock.psd" };
        let inside = if cfg!(windows) { "C:\\work\\Textures\\Final" } else { "/work/Textures/Final" };
        let outside = if cfg!(windows) { "D:\\Exports" } else { "/exports" };
        assert_eq!(relative_to_document(inside, Some(doc)), "Textures/Final");
        assert_eq!(relative_to_document(outside, Some(doc)), outside);
        assert_eq!(relative_to_document(inside, None), inside);
    }
}
