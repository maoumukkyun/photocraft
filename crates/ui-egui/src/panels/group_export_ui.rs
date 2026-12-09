//! The Group Export panel: the layers (usually groups) marked for export, each with its file
//! name, format, folder and either image or channel-packed output, plus buttons to add the
//! selected group or any group, to remove a target, to export, and fields for the hotkeys of
//! Export Groups and Export Selected Group.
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
pub(crate) const RUN: &str = "file.export.groupExport";
pub(crate) const RUN_SELECTED: &str = "file.export.groupExportSelected";

/// One export target as the panel shows it.
struct Shown {
    id: u64,
    name: String,
    target: Target,
    /// Where each copy goes, or why it can't be found yet, one per folder.
    files: Vec<String>,
    /// The names a packed channel can take its pixels from.
    sources: Vec<String>,
}

struct Facts {
    targets: Vec<Shown>,
    /// Groups not yet marked, for the Add menu: (id, indented name).
    unmarked: Vec<(u64, String)>,
    /// The active layer, when it isn't a target yet.
    addable: Option<u64>,
    doc_path: Option<String>,
}

fn facts(app: &PhotocraftApp) -> Option<Facts> {
    let st = app.session.active()?;
    let doc_name = st.path.clone().unwrap_or_else(|| st.doc.name.clone());
    let mut targets = Vec::new();
    let mut unmarked = Vec::new();
    for (path, _, l) in st.doc.walk() {
        match gx::read(l.xmp.as_deref()) {
            Some(t) => {
                let name = gx::file_name(&t, &doc_name, &l.name);
                let files = t
                    .folders
                    .iter()
                    .map(|f| match gx::resolve_folder(f, st.path.as_deref()) {
                        Some(dir) => dir.join(&name).to_string_lossy().into_owned(),
                        None => format!("{name} — {}", tl!("save the document first, or choose a folder")),
                    })
                    .collect();
                targets.push(Shown { id: l.id.0, name: l.name.clone(), files, sources: gx::descendant_names(&st.doc, l.id), target: t });
            }
            None if l.is_group() => unmarked.push((l.id.0, format!("{}{}", "  ".repeat(path.len().saturating_sub(1)), l.name))),
            None => {}
        }
    }
    let addable = st.active_layer.filter(|id| !targets.iter().any(|t| t.id == id.0)).map(|id| id.0);
    Some(Facts { targets, unmarked, addable, doc_path: st.path.clone() })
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

/// Run an export command and say what it wrote in the status bar. The menu items and their
/// hotkeys come here too, so a key press reports like the panel's buttons.
pub(crate) fn export(app: &mut PhotocraftApp, id: &str, params: Value) -> Result<Value, String> {
    let r = app.run(id, params)?;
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
    Ok(r)
}

/// A hotkey as typed (`Ctrl+Shift+E`) in the notation shortcuts are kept in, where `Cmd` is
/// Ctrl on Windows and Linux.
fn stored_hotkey(typed: &str) -> String {
    let typed = typed.trim();
    if cfg!(target_os = "macos") {
        return typed.to_string();
    }
    typed.split('+').map(|p| if p.trim().eq_ignore_ascii_case("ctrl") || p.trim().eq_ignore_ascii_case("control") { "Cmd" } else { p.trim() }).collect::<Vec<_>>().join("+")
}

/// The values a field committed this pass.
struct Landed {
    events: Vec<String>,
}

fn hotkey_row(app: &mut PhotocraftApp, ui: &mut egui::Ui, label: &str, command: &str) {
    let current = crate::input::shortcuts::shortcut_label(app, command).unwrap_or_default();
    let mut events = Vec::new();
    Row::new().show(ui, |ui, _| {
        Text::new(Label::from(label.to_string())).show(ui);
        let field = TextField::new(Label::from(label.to_string()), Bind::given(current.clone()))
            .placeholder(Label::from(tl!("e.g. Ctrl+Shift+E")))
            .id_salt(("hotkey", command))
            .show(ui);
        events = field.events.iter().filter_map(|e| e.landed().cloned()).collect();
    });
    let field = Landed { events };
    for value in &field.events {
        if *value != current {
            let key = stored_hotkey(value);
            match app.run("edit.keyboardShortcuts", json!({"set": {command: key}})) {
                Ok(_) => {
                    app.ui.status = if key.is_empty() { tl!("Hotkey removed").to_string() } else { format!("{} {}", tl!("Hotkey set:"), value.trim()) };
                    app.ui.status_error = false;
                }
                Err(e) => {
                    app.ui.status = e;
                    app.ui.status_error = true;
                }
            }
        }
    }
}

fn target_block(app: &mut PhotocraftApp, ui: &mut egui::Ui, row: &Shown, formats: &[Entry<&'static str>], doc_path: Option<&String>) {
    let id = row.id;
    let t = &row.target;
    Row::new().show(ui, |ui, _| {
        let out = Checkbox::new(Bind::given(t.enabled)).label(row.name.clone()).show(ui);
        if let Some(on) = out.value().copied()
            && on != t.enabled
        {
            let _ = app.run(SET, json!({"layer": id, "enabled": on}));
        }
        if IconButton::new(IconId::new("trash")).label(Label::from(tl!("Remove from export"))).show(ui).clicked() {
            let _ = app.run(SET, json!({"layer": id, "clear": true}));
        }
    });
    let name = TextField::new(Label::from(tl!("File name")), Bind::given(t.name.clone())).placeholder(Label::from(gx::DEFAULT_NAME)).id_salt("name").show(ui);
    for event in name.events.iter() {
        if let Some(value) = event.landed()
            && *value != t.name
        {
            let _ = app.run(SET, json!({"layer": id, "name": value}));
        }
    }
    Row::new().show(ui, |ui, _| {
        let current = gx::FORMATS.iter().map(|(ext, _)| *ext).find(|ext| *ext == t.format).unwrap_or("png");
        let picked = Select::new(tl!("Format").to_string(), Bind::given(current), formats).id_salt("format").show(ui);
        if let Some(f) = picked.value().copied()
            && f != current
        {
            let _ = app.run(SET, json!({"layer": id, "format": f}));
        }
        let modes = [Entry::new(false, tl!("Image").to_string()), Entry::new(true, tl!("Channel pack (RGBA)").to_string())];
        let packed = t.channels.is_some();
        let picked = Select::new(tl!("Output").to_string(), Bind::given(packed), &modes).id_salt("mode").show(ui);
        if let Some(p) = picked.value().copied()
            && p != packed
        {
            let _ = app.run(SET, json!({"layer": id, "channels": if p { json!(true) } else { Value::Null }}));
        }
    });
    if let Some(channels) = &t.channels {
        let mut entries = vec![Entry::new(String::new(), tl!("(none)").to_string())];
        entries.extend(row.sources.iter().map(|n| Entry::new(n.clone(), n.clone())));
        for (i, key) in gx::CHANNELS.iter().enumerate() {
            let current = channels[i].clone();
            let missing = !current.is_empty() && !row.sources.contains(&current);
            let mut shown = entries.clone();
            if missing {
                shown.push(Entry::new(current.clone(), format!("{current} ({})", tl!("missing"))));
            }
            let label = key.to_uppercase();
            Row::new().show(ui, |ui, _| {
                Text::new(Label::from(label.clone())).show(ui);
                let picked = Select::new(label.clone(), Bind::given(current.clone()), &shown).id_salt(("channel", i)).show(ui);
                if let Some(v) = picked.value().cloned()
                    && v != current
                {
                    let _ = app.run(SET, json!({"layer": id, "channels": {*key: v}}));
                }
            });
        }
        Text::new(Label::from(tl!("Each channel takes the brightness of a group inside this one, over black; none = 0 (A: opaque)."))).role(TypeRole::Caption).show(ui);
    }
    Text::new(Label::from(tl!("Folders (one copy in each)"))).role(TypeRole::Caption).show(ui);
    let count = t.folders.len();
    for (fi, current) in t.folders.iter().enumerate() {
        ui.push_id(("folder", fi), |ui| {
            Row::new().show(ui, |ui, _| {
                let field = TextField::new(Label::from(format!("{} {}", tl!("Folder"), fi + 1)), Bind::given(current.clone()))
                    .placeholder(Label::from(tl!("Same folder as the document")))
                    .id_salt("folder")
                    .show(ui);
                for event in field.events.iter() {
                    if let Some(value) = event.landed()
                        && value != current
                    {
                        let mut list = t.folders.clone();
                        list[fi] = value.clone();
                        let _ = app.run(SET, json!({"layer": id, "folders": list}));
                    }
                }
                if IconButton::new(IconId::new("folder_open")).label(Label::from(tl!("Choose Folder…"))).show(ui).clicked() {
                    let doc_path = doc_path.cloned();
                    let list = t.folders.clone();
                    let _ = app.ask_folder(move |app, picked| {
                        let mut list = list;
                        list[fi] = relative_to_document(&picked, doc_path.as_deref());
                        app.run(SET, json!({"layer": id, "folders": list}))
                    });
                }
                if count > 1 && IconButton::new(IconId::new("trash")).label(Label::from(tl!("Remove this folder"))).show(ui).clicked() {
                    let mut list = t.folders.clone();
                    list.remove(fi);
                    let _ = app.run(SET, json!({"layer": id, "folders": list}));
                }
            });
            if let Some(file) = row.files.get(fi) {
                Text::new(Label::from(file.clone())).role(TypeRole::Caption).show(ui);
            }
        });
    }
    if Button::new(tl!("Add Folder")).show(ui).clicked() {
        let doc_path = doc_path.cloned();
        let list = t.folders.clone();
        let _ = app.ask_folder(move |app, picked| {
            let mut list = list;
            list.push(relative_to_document(&picked, doc_path.as_deref()));
            app.run(SET, json!({"layer": id, "folders": list}))
        });
    }
    if Button::new(tl!("Export")).show(ui).clicked() {
        let _ = export(app, RUN, json!({"layers": [id]}));
    }
}

pub(crate) fn panel(app: &mut PhotocraftApp, ui: &mut egui::Ui) {
    let Some(f) = facts(app) else {
        Text::new(Label::from(tl!("Open a document to export its groups"))).role(TypeRole::Caption).show(ui);
        return;
    };
    // Adding: the selected layer, or any group from the menu.
    Row::new().show(ui, |ui, _| {
        if Button::new(tl!("Add Selected")).enabled(f.addable.is_some()).show(ui).clicked()
            && let Some(id) = f.addable
        {
            let _ = app.run(SET, json!({"layer": id, "enabled": true}));
        }
        if !f.unmarked.is_empty() {
            let mut entries = vec![Entry::new(0u64, tl!("Add group…").to_string())];
            entries.extend(f.unmarked.iter().map(|(id, name)| Entry::new(*id, name.clone())));
            let picked = Select::new(tl!("Add group").to_string(), Bind::given(0u64), &entries).id_salt("add-group").show(ui);
            if let Some(id) = picked.value().copied()
                && id != 0
            {
                let _ = app.run(SET, json!({"layer": id, "enabled": true}));
            }
        }
    });
    ui.separator();
    if f.targets.is_empty() {
        Text::new(Label::from(tl!("No groups to export yet. Select a group and press Add Selected, or pick one from Add group."))).role(TypeRole::Caption).show(ui);
    }
    let formats: Vec<Entry<&'static str>> = gx::FORMATS.iter().map(|(ext, label)| Entry::new(*ext, (*label).to_string())).collect();
    for row in &f.targets {
        ui.push_id(("group-export", row.id), |ui| target_block(app, ui, row, &formats, f.doc_path.as_ref()));
        ui.separator();
    }
    let any_enabled = f.targets.iter().any(|r| r.target.enabled);
    if Button::new(tl!("Export All")).enabled(any_enabled).show(ui).clicked() {
        let _ = export(app, RUN, json!({}));
    }
    ui.separator();
    Text::new(Label::from(tl!("Hotkeys"))).role(TypeRole::Caption).show(ui);
    hotkey_row(app, ui, tl!("Export All"), RUN);
    hotkey_row(app, ui, tl!("Export Selected Group"), RUN_SELECTED);
    Text::new(Label::from(tl!("Type a key such as Ctrl+Shift+E and press Enter; clear the field to remove it. Edit › Keyboard Shortcuts lists them too."))).role(TypeRole::Caption).show(ui);
}

#[cfg(test)]
mod tests {
    use super::{relative_to_document, stored_hotkey};

    #[test]
    fn a_folder_inside_the_documents_folder_is_kept_relative() {
        let doc = if cfg!(windows) { "C:\\work\\rock.psd" } else { "/work/rock.psd" };
        let inside = if cfg!(windows) { "C:\\work\\Textures\\Final" } else { "/work/Textures/Final" };
        let outside = if cfg!(windows) { "D:\\Exports" } else { "/exports" };
        assert_eq!(relative_to_document(inside, Some(doc)), "Textures/Final");
        assert_eq!(relative_to_document(outside, Some(doc)), outside);
        assert_eq!(relative_to_document(inside, None), inside);
    }

    #[test]
    fn ctrl_is_the_command_key_outside_macos() {
        if !cfg!(target_os = "macos") {
            assert_eq!(stored_hotkey(" ctrl + Shift+E "), "Cmd+Shift+E");
        }
        assert_eq!(stored_hotkey(""), "");
    }
}
