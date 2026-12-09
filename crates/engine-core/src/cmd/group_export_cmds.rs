//! Group export: a layer (usually a group) marked for one-click export keeps its file name,
//! folder and format in the layer's own XMP packet, so the settings travel inside the PSD and
//! come back when the file is opened again. One command writes every marked layer, each
//! rendered alone over the full canvas, so the files line up pixel for pixel.
//!
//! A target either writes its layer as an image, or packs four of the layer's descendants into
//! the red, green, blue and alpha channels of one texture: each source is rendered alone over
//! black and its brightness becomes the channel (an ORM or mask texture from separate groups).
//!
//! The settings live in one `rdf:Description` of their own (namespace [`NS`]) whose `settings`
//! attribute holds them as JSON. The rest of the packet is left as it was.

use std::sync::Arc;

use photocraft_color::BlendMode;
use photocraft_doc::{Document, Layer, LayerContent, LayerId};
use photocraft_raster::Surface;
use serde_json::{Map, Value, json};

use crate::commands::{CommandSpec, layer_param};
use crate::{EngineError, Result, Session};

const SET: &str = "layer.groupExport.set";
const LIST: &str = "layer.groupExport.list";
const RUN: &str = "file.export.groupExport";
const RUN_SELECTED: &str = "file.export.groupExportSelected";

/// The channel names, in pixel order.
pub const CHANNELS: [&str; 4] = ["r", "g", "b", "a"];

/// The namespace of the settings' description. Not a fetchable URL: only a name.
pub const NS: &str = "urn:photocraft:group-export:1";
const PREFIX: &str = "pcgx";

/// The formats a target can be written in, by extension, in menu order.
pub const FORMATS: &[(&str, &str)] = &[("png", "PNG"), ("tga", "TGA"), ("tif", "TIFF"), ("jpg", "JPEG"), ("psd", "PSD")];

/// The file name a new target starts with: the document's name, then the layer's.
pub const DEFAULT_NAME: &str = "{doc}_{layer}";

fn bad(cmd: &str, msg: impl Into<String>) -> EngineError {
    EngineError::BadParams { cmd: cmd.into(), msg: msg.into() }
}

/// One layer's export settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    /// Whether Export All writes it.
    pub enabled: bool,
    /// The file name, without folder; `{doc}` and `{layer}` are replaced. The extension comes
    /// from [`Target::format`] unless the name already ends in it.
    pub name: String,
    /// Where the file goes, one copy per folder (a Maya project and a Unity project, say): empty
    /// for the document's own folder, relative to the document's folder, or absolute. Never
    /// empty itself.
    pub folders: Vec<String>,
    /// The extension of one of [`FORMATS`].
    pub format: String,
    /// Channel packing: for each of R, G, B and A, the name of the descendant layer whose
    /// brightness fills it (empty: 0 for colour, opaque for alpha). `None` writes the layer as
    /// an image.
    pub channels: Option<[String; 4]>,
}

impl Default for Target {
    fn default() -> Self {
        Target { enabled: true, name: DEFAULT_NAME.into(), folders: vec![String::new()], format: "png".into(), channels: None }
    }
}

impl Target {
    pub fn to_json(&self) -> Value {
        let mut v = json!({"enabled": self.enabled, "name": self.name, "folders": self.folders, "format": self.format});
        if let Some(c) = &self.channels {
            v["channels"] = json!({"r": c[0], "g": c[1], "b": c[2], "a": c[3]});
        }
        v
    }

    /// Settings from JSON, any missing field taking its default; an unknown format is refused.
    fn from_json(v: &Value, cmd: &str) -> Result<Target> {
        let mut t = Target::default();
        t.merge(v.as_object().ok_or_else(|| bad(cmd, "settings must be an object"))?, cmd)?;
        Ok(t)
    }

    /// Replace the fields `p` names.
    fn merge(&mut self, p: &Map<String, Value>, cmd: &str) -> Result<()> {
        if let Some(v) = p.get("enabled") {
            self.enabled = v.as_bool().ok_or_else(|| bad(cmd, "`enabled` must be true or false"))?;
        }
        if let Some(v) = p.get("name") {
            let name = v.as_str().ok_or_else(|| bad(cmd, "`name` must be text"))?;
            check_name(name).map_err(|e| bad(cmd, e))?;
            self.name = name.to_string();
        }
        // `folder` (one) is what the first version kept; `folders` replaces the whole list.
        if let Some(v) = p.get("folder") {
            self.folders = vec![v.as_str().ok_or_else(|| bad(cmd, "`folder` must be text"))?.trim().to_string()];
        }
        if let Some(v) = p.get("folders") {
            let list = v.as_array().ok_or_else(|| bad(cmd, "`folders` must be a list of folders"))?;
            let list: Vec<String> = list.iter().map(|f| f.as_str().map(|f| f.trim().to_string()).ok_or_else(|| bad(cmd, "`folders` must be a list of folders"))).collect::<Result<_>>()?;
            if list.is_empty() {
                return Err(bad(cmd, "`folders` needs at least one folder (\"\" is the document's own)"));
            }
            self.folders = list;
        }
        if let Some(v) = p.get("format") {
            let f = v.as_str().ok_or_else(|| bad(cmd, "`format` must be text"))?.trim().trim_start_matches('.').to_ascii_lowercase();
            let f = match f.as_str() {
                "jpeg" => "jpg".to_string(),
                "tiff" => "tif".to_string(),
                _ => f,
            };
            if !FORMATS.iter().any(|(ext, _)| *ext == f) {
                let all: Vec<&str> = FORMATS.iter().map(|(ext, _)| *ext).collect();
                return Err(bad(cmd, format!("`format` must be one of {}", all.join(", "))));
            }
            self.format = f;
        }
        match p.get("channels") {
            None => {}
            // null or false: back to writing the layer as an image.
            Some(Value::Null | Value::Bool(false)) => self.channels = None,
            Some(Value::Bool(true)) => {
                self.channels.get_or_insert_with(Default::default);
            }
            Some(Value::Object(m)) => {
                let mut c = self.channels.clone().unwrap_or_default();
                for (k, v) in m {
                    let i = CHANNELS.iter().position(|n| n == k).ok_or_else(|| bad(cmd, format!("`channels` keys are r, g, b and a, not `{k}`")))?;
                    c[i] = match v {
                        Value::Null => String::new(),
                        Value::String(name) => name.trim().to_string(),
                        _ => return Err(bad(cmd, format!("`channels.{k}` must be a layer name or null"))),
                    };
                }
                self.channels = Some(c);
            }
            Some(_) => return Err(bad(cmd, "`channels` must be {\"r\",\"g\",\"b\",\"a\"} layer names, true, or null")),
        }
        Ok(())
    }
}

/// Characters a file name can't hold on Windows, which is the strictest of the desktops.
const RESERVED: &[char] = &['<', '>', ':', '"', '/', '\\', '|', '?', '*'];

/// Whether `name` is a usable file-name template: not blank, no folder separators or reserved
/// characters, no control characters.
fn check_name(name: &str) -> std::result::Result<(), String> {
    if name.trim().is_empty() {
        return Err("the file name is empty".into());
    }
    if let Some(c) = name.chars().find(|c| RESERVED.contains(c) || c.is_control()) {
        return Err(format!("the file name can't contain {c:?}; choose the folder in the Folder field"));
    }
    Ok(())
}

/// The layer or document name as a file-name part: reserved characters become `_`.
fn clean(part: &str) -> String {
    part.chars().map(|c| if RESERVED.contains(&c) || c.is_control() { '_' } else { c }).collect::<String>().trim().to_string()
}

/// The document's name without its extension.
pub fn doc_stem(doc_name: &str) -> String {
    let base = doc_name.rsplit(['/', '\\']).next().unwrap_or(doc_name);
    match base.rfind('.') {
        Some(i) if i > 0 => base[..i].to_string(),
        _ => base.to_string(),
    }
}

/// The file name a target writes: tokens replaced, the format's extension added when missing.
pub fn file_name(t: &Target, doc_name: &str, layer_name: &str) -> String {
    let stem = t.name.replace("{doc}", &clean(&doc_stem(doc_name))).replace("{layer}", &clean(layer_name));
    let ext = format!(".{}", t.format);
    let jpeg_alias = t.format == "jpg" && stem.to_ascii_lowercase().ends_with(".jpeg");
    let tiff_alias = t.format == "tif" && stem.to_ascii_lowercase().ends_with(".tiff");
    if stem.to_ascii_lowercase().ends_with(&ext) || jpeg_alias || tiff_alias { stem } else { format!("{stem}{ext}") }
}

/// The folder a target writes to: `folder` as given when absolute, else beneath the folder of
/// `doc_path`. `None` when the folder is relative and the document has never been saved.
pub fn resolve_folder(folder: &str, doc_path: Option<&str>) -> Option<std::path::PathBuf> {
    let f = std::path::Path::new(folder);
    if !folder.is_empty() && is_absolute(folder) {
        return Some(f.to_path_buf());
    }
    let base = std::path::Path::new(doc_path?).parent()?.to_path_buf();
    Some(if folder.is_empty() { base } else { base.join(f) })
}

/// Absolute on this platform, or a Windows drive or UNC path wherever we run, so a PSD made on
/// Windows reports its folder sensibly elsewhere too.
fn is_absolute(folder: &str) -> bool {
    let b = folder.as_bytes();
    std::path::Path::new(folder).is_absolute() || folder.starts_with("\\\\") || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && matches!(b[2], b'\\' | b'/'))
}

// ---------- the settings in the layer's XMP packet ----------

fn xml_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&apos;"),
            _ => o.push(c),
        }
    }
    o
}

fn xml_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&apos;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// Where our description sits in `xmp`: the byte range of the whole element.
fn our_element(xmp: &str) -> Option<(usize, usize)> {
    let marker = format!("xmlns:{PREFIX}=\"{NS}\"");
    let at = xmp.find(&marker)?;
    let start = xmp[..at].rfind("<rdf:Description")?;
    let end = at + xmp[at..].find("/>")? + 2;
    Some((start, end))
}

/// A layer's settings, if its XMP packet holds ours.
pub fn read(xmp: Option<&str>) -> Option<Target> {
    let x = xmp?;
    let (a, b) = our_element(x)?;
    let el = &x[a..b];
    let key = format!("{PREFIX}:settings=\"");
    let i = el.find(&key)? + key.len();
    let j = i + el[i..].find('"')?;
    let v: Value = serde_json::from_str(&xml_unescape(&el[i..j])).ok()?;
    Target::from_json(&v, SET).ok()
}

const EMPTY_PACKET_OPEN: &str = "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n";
const EMPTY_PACKET_CLOSE: &str = " </rdf:RDF>\n</x:xmpmeta>";

/// `xmp` with our settings replaced by `t` (or removed for `None`). `None` back means the packet
/// held nothing else, so the layer needs none.
pub fn write(xmp: Option<&str>, t: Option<&Target>) -> Option<String> {
    let mut x = xmp.unwrap_or("").to_string();
    while let Some((a, b)) = our_element(&x) {
        // The line our element sat on goes with it.
        let a = x[..a].rfind('\n').filter(|nl| x[nl + 1..a].trim().is_empty()).map_or(a, |nl| nl + 1);
        let b = if x[b..].starts_with('\n') { b + 1 } else { b };
        x.replace_range(a..b, "");
    }
    let element = t.map(|t| {
        format!("  <rdf:Description rdf:about=\"\" xmlns:{PREFIX}=\"{NS}\" {PREFIX}:settings=\"{}\"/>\n", xml_escape(&t.to_json().to_string()))
    });
    let empty = format!("{EMPTY_PACKET_OPEN}{EMPTY_PACKET_CLOSE}");
    if x.trim().is_empty() || x == empty {
        return element.map(|e| format!("{EMPTY_PACKET_OPEN}{e}{EMPTY_PACKET_CLOSE}"));
    }
    if let Some(e) = element {
        match x.rfind("</rdf:RDF>") {
            Some(at) => x.insert_str(at, &e),
            // A packet without an RDF body: keep it and add a body of our own inside it.
            None => match x.rfind("</x:xmpmeta>") {
                Some(at) => x.insert_str(at, &format!(" <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n{e} </rdf:RDF>\n")),
                None => return Some(format!("{EMPTY_PACKET_OPEN}{e}{EMPTY_PACKET_CLOSE}")),
            },
        }
    }
    Some(x)
}

// ---------- commands ----------

fn has_doc(s: &Session) -> std::result::Result<(), String> {
    s.active().map(|_| ()).ok_or_else(|| "no document open".into())
}

fn has_layer(s: &Session) -> std::result::Result<(), String> {
    let d = s.active().ok_or("no document open")?;
    d.active_layer.and_then(|id| d.doc.layer(id)).map(|_| ()).ok_or_else(|| "no active layer".into())
}

/// Set, change or clear one layer's settings: the fields given replace the stored ones (a layer
/// without settings starts from the defaults). One history step.
fn set(s: &mut Session, p: &Value) -> Result<Value> {
    let m = p.as_object().ok_or_else(|| bad(SET, "expected an object"))?;
    let id = layer_param(s, p)?;
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let layer = st.doc.layer(id).ok_or(EngineError::NoLayer(id))?;
    let current = layer.xmp.clone();
    let before = read(current.as_deref());
    let clear = m.get("clear").map(|v| v.as_bool().ok_or_else(|| bad(SET, "`clear` must be true or false"))).transpose()?.unwrap_or(false);
    let after = if clear {
        None
    } else {
        let mut t = before.clone().unwrap_or_default();
        t.merge(m, SET)?;
        Some(t)
    };
    let changed = before != after;
    if changed {
        let packet: Option<Arc<str>> = write(current.as_deref(), after.as_ref()).map(Into::into);
        s.edit(if clear { "Clear Export Settings" } else { "Export Settings" }, move |doc, _| {
            doc.layer_mut(id).ok_or(EngineError::NoLayer(id))?.xmp = packet;
            Ok(())
        })?;
        if let Some(st) = s.active_mut() {
            // Saved settings only; no canvas pixels need recompositing.
            st.last_damage = Some(photocraft_geom::Rect::EMPTY);
            st.record_damage();
        }
    }
    Ok(json!({"layer": id.0, "settings": after.map(|t| t.to_json()), "changed": changed}))
}

/// One row of [`list`]: a layer that has settings, or any group when `groups` is asked for.
struct Row {
    id: LayerId,
    name: String,
    group: bool,
    depth: usize,
    target: Option<Target>,
}

fn rows(doc: &Document, groups: bool) -> Vec<Row> {
    doc.walk()
        .into_iter()
        .filter_map(|(path, _, l)| {
            let target = read(l.xmp.as_deref());
            (target.is_some() || (groups && l.is_group())).then(|| Row {
                id: l.id,
                name: l.name.clone(),
                group: l.is_group(),
                depth: path.len().saturating_sub(1),
                target,
            })
        })
        .collect()
}

/// Every layer with settings (and, with `groups`, every group), top to bottom, with the file each
/// would write.
fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let groups = p.get("groups").and_then(Value::as_bool).unwrap_or(false);
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let doc_name = st.path.clone().unwrap_or_else(|| st.doc.name.clone());
    let path = st.path.clone();
    let out: Vec<Value> = rows(&st.doc, groups)
        .into_iter()
        .map(|r| {
            let files: Vec<Value> = r.target.as_ref().map_or_else(Vec::new, |t| {
                let name = file_name(t, &doc_name, &r.name);
                t.folders
                    .iter()
                    .map(|f| match resolve_folder(f, path.as_deref()) {
                        Some(dir) => json!(dir.join(&name).to_string_lossy()),
                        None => json!(name),
                    })
                    .collect()
            });
            json!({"layer": r.id.0, "name": r.name, "group": r.group, "depth": r.depth, "settings": r.target.map(|t| t.to_json()), "files": files})
        })
        .collect();
    Ok(json!({"layers": out, "saved": path.is_some()}))
}

/// `id` rendered alone over the whole canvas (visible, its own blend mode ignored): straight
/// RGBA, row by row.
fn render_alone(doc: &Document, id: LayerId) -> Result<Vec<[f32; 4]>> {
    let l = doc.layer(id).ok_or(EngineError::NoLayer(id))?;
    let mut alone = l.clone();
    alone.visible = true;
    alone.blend = if alone.is_group() { BlendMode::PassThrough } else { BlendMode::Normal };
    alone.clipped = false;
    let mut tmp = doc.clone();
    tmp.layers = vec![alone].into();
    tmp.selection = None;
    Ok(photocraft_compose::render(&tmp, doc.bounds()).px.to_vec())
}

/// A one-layer document the size of `doc`'s canvas holding `px`, an RGBA document for an RGB
/// source (so packed channels are written in colour whatever the source's mode).
fn document_of(doc: &Document, name: &str, px: &[[f32; 4]], rgb: bool) -> Document {
    let mode = if rgb { photocraft_color::ColorMode::Rgb } else { doc.mode };
    let mut out = Document::new(name.to_string(), doc.size, mode, doc.depth);
    out.resolution_dpi = doc.resolution_dpi;
    if !rgb {
        out.icc_profile = doc.icc_profile.clone();
    }
    let fmt = out.pixel_format();
    let mut surf = Surface::new(fmt);
    let rows: Vec<f32> = px.iter().flat_map(|q| photocraft_raster::from_rgba(&fmt, *q)).collect();
    surf.write_region(doc.bounds(), &rows);
    out.layers.push(Layer::new(name.to_string(), LayerContent::Raster(surf)));
    out
}

/// `id` rendered alone over the whole canvas (visible, its own blend mode ignored), as a
/// one-layer document the size of the canvas.
pub fn canvas_document(doc: &Document, id: LayerId) -> Result<Document> {
    let name = doc.layer(id).ok_or(EngineError::NoLayer(id))?.name.clone();
    Ok(document_of(doc, &name, &render_alone(doc, id)?, false))
}

/// The first layer named `name` inside `parent` (any depth, top to bottom).
fn descendant(doc: &Document, parent: LayerId, name: &str) -> Option<LayerId> {
    let walk = doc.walk();
    let (root, _, _) = walk.iter().find(|(_, _, l)| l.id == parent)?;
    walk.iter().find(|(path, _, l)| path.len() > root.len() && path.starts_with(root) && l.name == name).map(|(_, _, l)| l.id)
}

/// The names of the groups inside `parent`, top to bottom, for choosing a channel's source.
pub fn descendant_names(doc: &Document, parent: LayerId) -> Vec<String> {
    let walk = doc.walk();
    let Some((root, _, _)) = walk.iter().find(|(_, _, l)| l.id == parent) else { return Vec::new() };
    let mut names: Vec<String> = Vec::new();
    for (path, _, l) in &walk {
        if l.is_group() && path.len() > root.len() && path.starts_with(root) && !names.contains(&l.name) {
            names.push(l.name.clone());
        }
    }
    names
}

/// Brightness of a straight RGBA pixel composited over black (Rec. 709 weights).
fn brightness(p: [f32; 4]) -> f32 {
    ((0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]) * p[3]).clamp(0.0, 1.0)
}

/// The packed texture of target `id`: each channel the brightness of its source, or 0 (alpha:
/// opaque) without one. A source name that matches no layer inside the target is an error.
pub fn packed_document(doc: &Document, id: LayerId, channels: &[String; 4]) -> Result<Document> {
    let name = doc.layer(id).ok_or(EngineError::NoLayer(id))?.name.clone();
    let n = doc.size.width as usize * doc.size.height as usize;
    let mut px = vec![[0.0, 0.0, 0.0, 1.0]; n];
    for (i, source) in channels.iter().enumerate() {
        if source.is_empty() {
            continue;
        }
        let sid = descendant(doc, id, source)
            .ok_or_else(|| EngineError::Other(format!("channel {}: no layer named \"{source}\" inside \"{name}\"", CHANNELS[i].to_uppercase())))?;
        for (p, q) in px.iter_mut().zip(render_alone(doc, sid)?) {
            p[i] = brightness(q);
        }
    }
    Ok(document_of(doc, &name, &px, true))
}

/// Write every enabled target (or the `layers` given, enabled or not). A target that fails is
/// reported in `errors` and the others are still written.
fn run(s: &mut Session, p: &Value) -> Result<Value> {
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let doc_name = st.path.clone().unwrap_or_else(|| st.doc.name.clone());
    let path = st.path.clone();
    let only: Option<Vec<u64>> = match p.get("layers") {
        None | Some(Value::Null) => None,
        Some(Value::Array(a)) => Some(a.iter().map(|v| v.as_u64().ok_or_else(|| bad(RUN, "`layers` must be layer ids"))).collect::<Result<_>>()?),
        Some(_) => return Err(bad(RUN, "`layers` must be an array of layer ids")),
    };
    let dry = p.get("dryRun").and_then(Value::as_bool).unwrap_or(false);
    let picked: Vec<Row> = rows(&st.doc, false)
        .into_iter()
        .filter(|r| match &only {
            Some(ids) => ids.contains(&r.id.0),
            None => r.target.as_ref().is_some_and(|t| t.enabled),
        })
        .collect();
    if let Some(ids) = &only
        && let Some(missing) = ids.iter().find(|id| !picked.iter().any(|r| r.id.0 == **id))
    {
        return Err(bad(RUN, format!("layer {missing} has no export settings")));
    }
    if picked.is_empty() {
        return Err(bad(RUN, "no layer is marked for export"));
    }
    let doc = st.doc.clone();
    let mut files = Vec::new();
    let mut errors = Vec::new();
    for r in picked {
        let Some(t) = r.target else { continue };
        let name = file_name(&t, &doc_name, &r.name);
        // Encoded once, written to every folder.
        let mut encoded: Option<std::result::Result<(Vec<u8>, Value), String>> = None;
        for folder in &t.folders {
            let Some(dir) = resolve_folder(folder, path.as_deref()) else {
                errors.push(json!({"layer": r.id.0, "name": r.name, "folder": folder, "error": "save the document first, or choose a full folder path, so the folder can be found"}));
                continue;
            };
            let file_str = dir.join(&name).to_string_lossy().to_string();
            if dry {
                files.push(json!({"layer": r.id.0, "name": r.name, "path": file_str}));
                continue;
            }
            let bytes = encoded.get_or_insert_with(|| encode_target(&doc, r.id, &t, &name).map_err(|e| e.to_string()));
            let written = match bytes {
                Ok((bytes, warnings)) => write_bytes(&dir, &file_str, bytes).map(|()| (bytes.len(), warnings.clone())).map_err(|e| e.to_string()),
                Err(e) => Err(e.clone()),
            };
            match written {
                Ok((n, warnings)) => files.push(json!({"layer": r.id.0, "name": r.name, "path": file_str, "bytes": n, "warnings": warnings})),
                Err(e) => errors.push(json!({"layer": r.id.0, "name": r.name, "path": file_str, "error": e})),
            }
        }
    }
    Ok(json!({"files": files, "errors": errors, "dryRun": dry}))
}

/// Export the targets the selection is in: every selected layer that is a target, and the
/// nearest target enclosing the active layer.
fn run_selected(s: &mut Session, p: &Value) -> Result<Value> {
    let st = s.active().ok_or(EngineError::NoDocument)?;
    let walk = st.doc.walk();
    let is_target = |id: LayerId| st.doc.layer(id).is_some_and(|l| read(l.xmp.as_deref()).is_some());
    let mut ids: Vec<u64> = st.selected_layers().iter().copied().filter(|id| is_target(*id)).map(|id| id.0).collect();
    if let Some(active) = st.active_layer
        && let Some((path, _, _)) = walk.iter().find(|(_, _, l)| l.id == active)
    {
        // The active layer itself or its nearest enclosing target.
        let nearest = (0..=path.len()).rev().find_map(|n| walk.iter().find(|(q, _, l)| q.as_slice() == &path[..n] && is_target(l.id)).map(|(_, _, l)| l.id));
        if let Some(id) = nearest
            && !ids.contains(&id.0)
        {
            ids.push(id.0);
        }
    }
    if ids.is_empty() {
        return Err(bad(RUN_SELECTED, "the selected layers are not in a group marked for export"));
    }
    let mut q = p.as_object().cloned().unwrap_or_default();
    q.insert("layers".into(), json!(ids));
    run(s, &Value::Object(q))
}

/// The target's file contents (`file` only names the format) and the encoder's warnings.
fn encode_target(doc: &Document, id: LayerId, t: &Target, file: &str) -> Result<(Vec<u8>, Value)> {
    let one = match &t.channels {
        Some(c) => packed_document(doc, id, c)?,
        None => canvas_document(doc, id)?,
    };
    let out = photocraft_io::export(&one, file, &Default::default()).map_err(|e| EngineError::Other(e.to_string()))?;
    Ok((out.bytes, json!(out.warnings)))
}

fn write_bytes(dir: &std::path::Path, file: &str, bytes: &[u8]) -> Result<()> {
    create_dir(dir)?;
    crate::file_cmds::write_file(file, bytes)
}

#[cfg(not(target_arch = "wasm32"))]
fn create_dir(dir: &std::path::Path) -> Result<()> {
    std::fs::create_dir_all(dir).map_err(|e| EngineError::Other(format!("can't create {}: {e}", dir.display())))
}

#[cfg(target_arch = "wasm32")]
fn create_dir(_: &std::path::Path) -> Result<()> {
    Err(EngineError::Other("writing files needs the desktop app".into()))
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec {
            id: SET,
            label: "Group Export Settings",
            menu: &[],
            shortcut: None,
            params: r#"{"layer":id?,"enabled":bool?,"name":text?,"folder":text?,"folders":[text]?,"format":"png|tga|tif|jpg|psd"?,"channels":{"r":name|null,"g":…,"b":…,"a":…}|true|null?,"clear":bool=false} → {"layer","settings","changed"} (no layer: the active layer; given fields replace the stored ones, a layer without settings starts from enabled, "{doc}_{layer}", the document's folder, png; name tokens {doc} and {layer}; folder/folders: one file per folder, "" = the document's folder, relative = beneath it; kept in the layer's XMP, saved in the PSD)"#,
            enabled: has_layer,
            run: set,
            journal: true,
        },
        CommandSpec {
            id: LIST,
            label: "Group Export List",
            menu: &[],
            shortcut: None,
            params: r#"{"groups":bool=false} → {"layers":[{"layer","name","group","depth","settings","file"}],"saved"} (layers with export settings, top to bottom; groups: every group too)"#,
            enabled: has_doc,
            run: list,
            journal: false,
        },
        CommandSpec {
            id: RUN,
            label: "Export Groups",
            menu: &["File", "Export"],
            shortcut: None,
            params: r#"{"layers":[id]?,"dryRun":bool=false} → {"files":[{"layer","name","path","bytes"}],"errors":[…]} (no layers: every enabled one; each rendered alone over the full canvas and written to its folder, replacing a file of the same name; a failed layer is reported and the others still written)"#,
            enabled: has_doc,
            run,
            journal: true,
        },
        CommandSpec {
            id: RUN_SELECTED,
            label: "Export Selected Group",
            menu: &["File", "Export"],
            shortcut: None,
            params: r#"{"dryRun":bool=false} → as file.export.groupExport (the selected layers that are marked for export, and the marked group the active layer is in)"#,
            enabled: has_layer,
            run: run_selected,
            journal: true,
        },
    ]
}

#[cfg(test)]
mod tests;
