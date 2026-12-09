use super::*;

/// Another app's data in the same layer packet, which our settings must leave as it was.
const FOREIGN: &str = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:app="http://example.com/app/1.0/"><app:arc>120</app:arc></rdf:Description></rdf:RDF></x:xmpmeta>"#;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pc-group-export-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A 40 × 30 transparent document with two groups, each holding a pixel layer that fills a
/// different corner, and a loose red layer over everything. Returns the two groups' ids.
fn two_groups(s: &mut Session) -> (LayerId, LayerId) {
    s.execute("file.new", json!({"width": 40, "height": 30, "depth": 8, "mode": "rgb", "background": "transparent"})).unwrap();
    let fmt = s.active().unwrap().doc.pixel_format();
    let filled = |name: &str, rect: photocraft_geom::Rect, rgba: [f32; 4]| {
        let mut l = Layer::raster(name, fmt);
        let surf = l.surface_mut().unwrap();
        let data: Vec<f32> = (0..rect.width() * rect.height()).flat_map(|_| photocraft_raster::from_rgba(&fmt, rgba)).collect();
        surf.write_region(rect, &data);
        l
    };
    let a = Layer::group("Albedo", vec![filled("a", photocraft_geom::Rect::new(0, 0, 10, 10), [0.0, 1.0, 0.0, 1.0])]);
    let b = Layer::group("Rough ness", vec![filled("b", photocraft_geom::Rect::new(30, 20, 40, 30), [0.0, 0.0, 1.0, 1.0])]);
    let (ia, ib) = (a.id, b.id);
    let loose = filled("loose", photocraft_geom::Rect::new(0, 0, 40, 30), [1.0, 0.0, 0.0, 1.0]);
    s.edit("setup", move |doc, _| {
        doc.layers = vec![a, b, loose].into();
        Ok(())
    })
    .unwrap();
    (ia, ib)
}

#[test]
fn settings_keep_another_apps_xmp_and_come_out_as_they_went_in() {
    let t = Target { enabled: false, name: "T_{doc} & 'q'".into(), folders: vec!["Tex/Out".into(), "D:\\Unity\\Assets".into()], format: "tga".into(), channels: Some(["AO".into(), String::new(), "R & \"x\"".into(), String::new()]) };
    let x = write(Some(FOREIGN), Some(&t)).unwrap();
    assert_eq!(read(Some(&x)), Some(t.clone()));
    assert!(x.contains("<app:arc>120</app:arc>"), "{x}");
    // Writing again replaces ours instead of adding a second description.
    let t2 = Target { format: "png".into(), ..t };
    let x2 = write(Some(&x), Some(&t2)).unwrap();
    assert_eq!(x2.matches(NS).count(), 1);
    assert_eq!(read(Some(&x2)), Some(t2));
    // Clearing gives the other app's packet back; a packet that held only ours goes away.
    let cleared = write(Some(&x2), None).unwrap();
    assert!(read(Some(&cleared)).is_none() && cleared.contains("<app:arc>120</app:arc>"));
    let only_ours = write(None, Some(&Target::default())).unwrap();
    assert_eq!(write(Some(&only_ours), None), None);
}

#[test]
fn set_is_one_undoable_step_and_refuses_bad_values() {
    let mut s = crate::session();
    let (a, _) = two_groups(&mut s);
    let r = s.execute(SET, json!({"layer": a.0, "folder": "Textures", "format": "TGA"})).unwrap();
    assert_eq!(r["settings"]["format"], "tga");
    assert_eq!(r["settings"]["name"], DEFAULT_NAME, "unset fields start from the defaults");
    let again = s.execute(SET, json!({"layer": a.0, "folder": "Textures"})).unwrap();
    assert_eq!(again["changed"], false);
    for bad in [json!({"layer": a.0, "format": "bmp"}), json!({"layer": a.0, "name": "sub/dir"}), json!({"layer": a.0, "name": "  "})] {
        assert!(s.execute(SET, bad.clone()).is_err(), "{bad}");
    }
    s.execute("edit.undo", json!({})).unwrap();
    assert!(read(s.active().unwrap().doc.layer(a).unwrap().xmp.as_deref()).is_none(), "undo removes the settings");
}

#[test]
fn export_writes_each_group_alone_over_the_full_canvas_into_its_folder() {
    let dir = temp_dir("write");
    let mut s = crate::session();
    let (a, b) = two_groups(&mut s);
    s.active_mut().unwrap().path = Some(dir.join("rock.psd").to_string_lossy().into());
    s.execute(SET, json!({"layer": a.0, "name": "T_{doc}_D", "folder": "Textures", "format": "png"})).unwrap();
    s.execute(SET, json!({"layer": b.0, "folder": "", "format": "tga"})).unwrap();
    let r = s.execute(RUN, json!({})).unwrap();
    assert_eq!(r["errors"], json!([]));
    let png = dir.join("Textures").join("T_rock_D.png");
    let tga = dir.join("rock_Rough ness.tga");
    for (path, at, want) in [(&png, (2, 2), [0.0, 1.0, 0.0, 1.0]), (&tga, (35, 25), [0.0, 0.0, 1.0, 1.0])] {
        let mut out = photocraft_io::import(&path.to_string_lossy(), &std::fs::read(path).unwrap()).unwrap().document;
        // A Targa opens with its alpha as a channel; read it back as transparency.
        photocraft_io::tga_alpha_channel_to_transparency(&mut out);
        assert_eq!(out.size, s.active().unwrap().doc.size, "{path:?} covers the whole canvas");
        let flat = photocraft_compose::render(&out, out.bounds());
        let px = |x: usize, y: usize| flat.px[y * out.size.width as usize + x];
        assert_eq!(px(at.0, at.1), want, "{path:?} holds its group");
        // The loose red layer and the other group are not in the file.
        assert!(px(20, 15)[3] < 1e-3, "{path:?} shows only its group: {:?} {:?}", px(20, 15), out.layers.iter().map(|l| l.name.clone()).collect::<Vec<_>>());
    }
    // A disabled target is skipped by Export All but written when named.
    s.execute(SET, json!({"layer": b.0, "enabled": false})).unwrap();
    let r = s.execute(RUN, json!({"dryRun": true})).unwrap();
    assert_eq!(r["files"].as_array().unwrap().len(), 1);
    let r = s.execute(RUN, json!({"layers": [b.0], "dryRun": true})).unwrap();
    assert_eq!(r["files"][0]["layer"], b.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_unsaved_document_reports_a_relative_folder_and_still_writes_an_absolute_one() {
    let dir = temp_dir("unsaved");
    let mut s = crate::session();
    let (a, b) = two_groups(&mut s);
    s.execute(SET, json!({"layer": a.0, "folder": "Textures"})).unwrap();
    s.execute(SET, json!({"layer": b.0, "folder": dir.to_string_lossy(), "name": "{layer}"})).unwrap();
    let r = s.execute(RUN, json!({})).unwrap();
    assert_eq!(r["errors"].as_array().unwrap().len(), 1);
    assert_eq!(r["errors"][0]["layer"], a.0);
    assert!(dir.join("Rough ness.png").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_survive_saving_and_reopening_the_psd() {
    let dir = temp_dir("psd");
    let mut s = crate::session();
    let (a, _) = two_groups(&mut s);
    s.execute(SET, json!({"layer": a.0, "name": "T_{doc}_D", "folder": "Textures", "format": "tga"})).unwrap();
    let doc = s.active().unwrap().doc.clone();
    let bytes = photocraft_io::export(&doc, "x.psd", &Default::default()).unwrap().bytes;
    let back = photocraft_io::import("x.psd", &bytes).unwrap().document;
    let found: Vec<_> = back.walk().into_iter().filter_map(|(_, _, l)| read(l.xmp.as_deref()).map(|t| (l.name.clone(), t))).collect();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].0, "Albedo");
    assert_eq!((found[0].1.name.as_str(), found[0].1.folders.as_slice(), found[0].1.format.as_str()), ("T_{doc}_D", &["Textures".to_string()][..], "tga"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn file_names_take_the_format_extension_once() {
    let t = |name: &str, format: &str| Target { name: name.into(), format: format.into(), ..Target::default() };
    assert_eq!(file_name(&t("{doc}_{layer}", "png"), "C:\\work\\rock.v2.psd", "A/B"), "rock.v2_A_B.png");
    assert_eq!(file_name(&t("mask.PNG", "png"), "x.psd", "l"), "mask.PNG");
    assert_eq!(file_name(&t("photo.jpeg", "jpg"), "x.psd", "l"), "photo.jpeg");
    assert!(resolve_folder("Textures", None).is_none());
    assert!(resolve_folder("D:\\Exports", None).is_some(), "a Windows drive path is absolute everywhere");
}

/// A group "ORM" holding "AO" (white everywhere) and "Rough" (50 % gray on the left half only).
fn orm(s: &mut Session) -> LayerId {
    s.execute("file.new", json!({"width": 8, "height": 4, "depth": 8, "mode": "rgb", "background": "transparent"})).unwrap();
    let fmt = s.active().unwrap().doc.pixel_format();
    let filled = |name: &str, rect: photocraft_geom::Rect, rgba: [f32; 4]| {
        let mut l = Layer::raster(name, fmt);
        let data: Vec<f32> = (0..rect.width() * rect.height()).flat_map(|_| photocraft_raster::from_rgba(&fmt, rgba)).collect();
        l.surface_mut().unwrap().write_region(rect, &data);
        l
    };
    let ao = Layer::group("AO", vec![filled("white", photocraft_geom::Rect::new(0, 0, 8, 4), [1.0; 4])]);
    let rough = filled("Rough", photocraft_geom::Rect::new(0, 0, 4, 4), [0.5, 0.5, 0.5, 1.0]);
    let g = Layer::group("ORM", vec![rough, ao]);
    let id = g.id;
    s.edit("setup", move |doc, _| {
        doc.layers = vec![g].into();
        Ok(())
    })
    .unwrap();
    id
}

#[test]
fn channel_packing_puts_each_source_in_its_channel() {
    let dir = temp_dir("pack");
    let mut s = crate::session();
    let id = orm(&mut s);
    s.active_mut().unwrap().path = Some(dir.join("rock.psd").to_string_lossy().into());
    s.execute(SET, json!({"layer": id.0, "name": "T_{doc}_ORM", "channels": {"r": "AO", "g": "Rough"}})).unwrap();
    let r = s.execute(RUN, json!({})).unwrap();
    assert_eq!(r["errors"], json!([]));
    let path = dir.join("T_rock_ORM.png");
    let out = photocraft_io::import(&path.to_string_lossy(), &std::fs::read(&path).unwrap()).unwrap().document;
    let flat = photocraft_compose::render(&out, out.bounds());
    let (left, right) = (flat.px[0], flat.px[7]);
    assert!(left[0] > 0.99 && right[0] > 0.99, "R is AO everywhere: {left:?} {right:?}");
    assert!((left[1] - 0.5).abs() < 0.02 && right[1] < 0.01, "G is Rough where it is painted: {left:?} {right:?}");
    assert!(left[2] < 0.01 && left[3] > 0.99, "an empty B is 0 and an empty A opaque: {left:?}");
    // A source that isn't in the group is reported, and nothing is written for it.
    s.execute(SET, json!({"layer": id.0, "channels": {"b": "Metal"}})).unwrap();
    let r = s.execute(RUN, json!({})).unwrap();
    assert!(r["errors"][0]["error"].as_str().unwrap().contains("Metal"), "{r}");
    // Back to an image.
    let r = s.execute(SET, json!({"layer": id.0, "channels": null})).unwrap();
    assert!(r["settings"].get("channels").is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn export_selected_finds_the_marked_group_around_the_active_layer() {
    let mut s = crate::session();
    let (a, b) = two_groups(&mut s);
    s.active_mut().unwrap().path = Some(std::env::temp_dir().join("rock.psd").to_string_lossy().into());
    s.execute(SET, json!({"layer": a.0})).unwrap();
    s.execute(SET, json!({"layer": b.0})).unwrap();
    let inner = match &s.active().unwrap().doc.layer(a).unwrap().content {
        LayerContent::Group(g) => g.children[0].id,
        _ => unreachable!(),
    };
    s.execute("layer.select", json!({"layer": inner.0})).unwrap();
    let r = s.execute(RUN_SELECTED, json!({"dryRun": true})).unwrap();
    let files = r["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["layer"], a.0);
}

#[test]
fn every_folder_gets_a_copy_and_old_single_folder_settings_still_read() {
    let dir = temp_dir("multi");
    let mut s = crate::session();
    let (a, _) = two_groups(&mut s);
    s.active_mut().unwrap().path = Some(dir.join("rock.psd").to_string_lossy().into());
    let unity = dir.join("unity").join("Assets");
    s.execute(SET, json!({"layer": a.0, "name": "T_{doc}_D", "folders": ["maya/sourceimages", unity.to_string_lossy()]})).unwrap();
    let r = s.execute(RUN, json!({})).unwrap();
    assert_eq!(r["errors"], json!([]));
    let maya = dir.join("maya").join("sourceimages").join("T_rock_D.png");
    let unity = unity.join("T_rock_D.png");
    assert_eq!(std::fs::read(&maya).unwrap(), std::fs::read(&unity).unwrap(), "both folders hold the same file");
    assert!(s.execute(SET, json!({"layer": a.0, "folders": []})).is_err(), "a target keeps at least one folder");
    // Settings saved by the first version, with a single `folder`.
    let old = r#"<x:xmpmeta xmlns:x="adobe:ns:meta/"><rdf:RDF xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#"><rdf:Description rdf:about="" xmlns:pcgx="urn:photocraft:group-export:1" pcgx:settings="{&quot;enabled&quot;:true,&quot;name&quot;:&quot;x&quot;,&quot;folder&quot;:&quot;Textures&quot;,&quot;format&quot;:&quot;png&quot;}"/></rdf:RDF></x:xmpmeta>"#;
    assert_eq!(read(Some(old)).unwrap().folders, vec!["Textures".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}
