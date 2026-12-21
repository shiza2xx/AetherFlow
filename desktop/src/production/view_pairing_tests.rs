use super::*;
use serde_json::{Value, json};

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    folder: PathBuf,
    scope: ViewPromptScope,
    color: PathBuf,
    other_color: PathBuf,
    depth: PathBuf,
    other_depth: PathBuf,
    source_file: PathBuf,
    outside: PathBuf,
    route: Route,
}

fn fixture() -> Fixture {
    fixture_with_source(false)
}

fn fixture_with_source(gif: bool) -> Fixture {
    let tmp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(tmp.path().join("library"));
    let project = library.create("Depth pair example").unwrap();
    let root = project.root;
    let original = tmp.path().join("color-a.png");
    let other_color = tmp.path().join("color-b.png");
    let depth = tmp.path().join("depth-a.png");
    let other_depth = tmp.path().join("depth-b.png");
    let outside = tmp.path().join("handoffs");
    fs::create_dir(&outside).unwrap();
    image::RgbImage::from_pixel(40, 32, image::Rgb([160, 80, 25]))
        .save(&original)
        .unwrap();
    image::RgbImage::from_pixel(40, 32, image::Rgb([25, 55, 190]))
        .save(&other_color)
        .unwrap();
    image::GrayImage::from_fn(40, 32, |x, y| image::Luma([(x * 3 + y * 2) as u8]))
        .save(&depth)
        .unwrap();
    image::GrayImage::from_fn(40, 32, |x, y| image::Luma([(x * 2 + y * 3 + 8) as u8]))
        .save(&other_depth)
        .unwrap();
    let catalog = crate::characters::Catalog::default()
        .create(&root, "Candle keeper")
        .unwrap();
    let id = catalog.selected().unwrap().id.clone();
    let source_path = if gif {
        let path = tmp.path().join("legacy-source.gif");
        image::RgbaImage::from_pixel(32, 24, image::Rgba([28, 95, 190, 255]))
            .save(&path)
            .unwrap();
        path
    } else {
        original.clone()
    };
    let catalog = catalog.import_reference(&root, &id, &source_path).unwrap();
    let card = catalog.selected().unwrap();
    let folder = card.path(&root);
    let source_file = card.references[0].source(&folder);
    let source = card
        .references
        .iter()
        .map(|r| r.digest().to_owned())
        .collect::<Vec<_>>();
    let route = Route::open(&folder)
        .unwrap()
        .advance(&folder, &source)
        .unwrap();
    let scope = ViewPromptScope {
        root: root.clone(),
        project: project.info.id,
        card: id,
        revision: route.revision,
        source,
        texture_group: None,
    };
    Fixture {
        _tmp: tmp,
        root,
        folder,
        scope,
        color: original,
        other_color,
        depth,
        other_depth,
        source_file,
        outside,
        route,
    }
}

fn live_scope(f: &Fixture, route: &Route) -> ViewPromptScope {
    ViewPromptScope {
        revision: route.revision,
        ..f.scope.clone()
    }
}

fn all_pairs(f: &Fixture) -> Route {
    let mut route = f.route.clone();
    for slot in slots(1) {
        let path = if color_for_depth(slot).is_some() {
            &f.depth
        } else {
            &f.color
        };
        route = route.ingest(&f.folder, slot, path).unwrap();
    }
    route
}

fn raw_inventory(folder: &Path) -> std::collections::BTreeMap<PathBuf, String> {
    fn visit(top: &Path, dir: &Path, found: &mut std::collections::BTreeMap<PathBuf, String>) {
        for file in fs::read_dir(dir).unwrap() {
            let file = file.unwrap();
            let path = file.path();
            let rel = path.strip_prefix(top).unwrap().to_path_buf();
            if file.file_type().unwrap().is_dir() {
                found.insert(rel, "directory".into());
                visit(top, &path, found);
            } else {
                found.insert(rel, digest(&fs::read(&path).unwrap()));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    visit(folder, folder, &mut out);
    out
}

#[test]
fn character_depth_exact_color_revision_reimport_and_history_do_not_fallback() {
    let f = fixture();
    let head = Slot::View(Part::Head, Face::Front, true);
    let color = color_for_depth(head).unwrap();
    let body = Slot::View(Part::Body, Face::Left, true);
    let body_color = color_for_depth(body).unwrap();
    let route = f.route.ingest(&f.folder, body_color, &f.color).unwrap();
    let stable = raw_inventory(&f.folder);
    assert_eq!(
        route.ingest(&f.folder, head, &f.depth).err().as_deref(),
        Some(PARENT_REQUIRED)
    );
    assert_eq!(raw_inventory(&f.folder), stable);
    let route = route
        .ingest(&f.folder, body, &f.depth)
        .unwrap()
        .ingest(&f.folder, color, &f.color)
        .unwrap();
    let both = live_scope(&f, &route)
        .import_scoped_depth(&route, head, &f.depth)
        .unwrap();
    let first = both.depth_view_key(head, None).unwrap();
    assert_eq!(first.parent.as_ref().unwrap().color_version, 0);
    assert_eq!(both.depth_pair_state(body, None), DepthPairState::Matched);
    let approved_file = both.get(head).unwrap().path(&f.folder);
    let original_depth = fs::read(&approved_file).unwrap();

    let changed = both.ingest(&f.folder, color, &f.other_color).unwrap();
    assert_eq!(
        changed.depth_pair_state(head, None),
        DepthPairState::EarlierColor
    );
    assert_eq!(
        changed.depth_pair_state(body, None),
        DepthPairState::Matched
    );
    assert!(
        live_scope(&f, &both)
            .import_scoped_depth(&both, head, &f.depth)
            .is_err()
    );
    let restored_color = live_scope(&f, &changed)
        .restore_view_version(color, 0, &both.get(color).unwrap().sha256, None)
        .unwrap();
    assert_eq!(restored_color.get(color), both.get(color));
    assert_eq!(restored_color.current_view(color).unwrap().0, 2);
    assert_eq!(
        restored_color.depth_pair_state(head, None),
        DepthPairState::EarlierColor
    );
    let visible = live_scope(&f, &restored_color)
        .preview_depth_pair(&first, false)
        .unwrap();
    assert!(visible.0.status.contains("earlier Color"));
    assert_eq!(visible.0.color_version, Some(0));
    assert_eq!(
        visible.0.color.as_ref().unwrap().get_pixel(0, 0).0,
        [160, 80, 25, 255]
    );
    drop(visible);

    let fresh = live_scope(&f, &restored_color)
        .import_scoped_depth(&restored_color, head, &f.depth)
        .unwrap();
    assert_eq!(fresh.revision, restored_color.revision + 1);
    assert_eq!(fresh.items[&head.key()].len(), 2);
    assert_eq!(fresh.get(head).unwrap().sha256, first.sha256);
    assert_eq!(
        fresh
            .depth_view_key(head, None)
            .unwrap()
            .parent
            .unwrap()
            .color_version,
        2
    );
    assert_eq!(fresh.depth_pair_state(head, None), DepthPairState::Matched);
    assert_eq!(fs::read(&approved_file).unwrap(), original_depth);
    let scope = live_scope(&f, &fresh);
    assert!(
        scope
            .restore_view_version(head, 0, &first.sha256, None)
            .is_err()
    );
    let old = scope.preview_depth_pair(&first, true).unwrap();
    assert!(old.0.status.contains("earlier Color"));
    drop(old);
    let replay = scope.import_scoped_depth(&fresh, head, &f.depth).unwrap();
    assert_eq!(replay, fresh);
    let newer = scope
        .import_scoped_depth(&fresh, head, &f.other_depth)
        .unwrap();
    let prior = newer.depth_view_key(head, Some(1)).unwrap();
    let result = live_scope(&f, &newer)
        .restore_view_version(head, 1, &prior.sha256, None)
        .unwrap();
    assert_eq!(
        result.depth_view_key(head, None).unwrap().parent,
        prior.parent
    );
    assert_eq!(result.depth_pair_state(body, None), DepthPairState::Matched);
    let saved_path = f.folder.join(INDEX);
    let saved = fs::read(&saved_path).unwrap();
    let mut invalid: Value = serde_json::from_slice(&saved).unwrap();
    invalid["depth_parents"][head.key()]["3"]["colorVersion"] = json!(8);
    fs::write(&saved_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
    assert!(Route::open(&f.folder).is_err());
    fs::write(&saved_path, saved).unwrap();

    let bound_color = result.get(color).unwrap().path(&f.folder);
    let source_bytes = fs::read(&bound_color).unwrap();
    let mut changed_bytes = source_bytes.clone();
    changed_bytes[33] ^= 1;
    fs::write(&bound_color, &changed_bytes).unwrap();
    let damaged = raw_inventory(&f.folder);
    assert_eq!(
        live_scope(&f, &result)
            .import_scoped_depth(&result, head, &f.depth)
            .err()
            .as_deref(),
        Some(PARENT_UNVERIFIED)
    );
    let unavailable = live_scope(&f, &result)
        .preview_depth_pair(&result.depth_view_key(head, None).unwrap(), false)
        .unwrap();
    assert!(unavailable.0.color.is_none());
    assert!(unavailable.0.status.contains("could not be verified"));
    drop(unavailable);
    assert_eq!(raw_inventory(&f.folder), damaged);
    fs::write(bound_color, source_bytes).unwrap();
}

#[test]
fn character_depth_gates_both_review_steps_and_physical_mesh_handoff_but_keeps_v1_and_gif_source() {
    let f = fixture_with_source(true);
    assert_eq!(f.source_file.extension().unwrap(), "gif");
    let waiting = all_pairs(&f);
    let waiting = live_scope(&f, &waiting)
        .import_scoped_depth(
            &waiting,
            Slot::View(Part::Head, Face::Back, true),
            &f.other_depth,
        )
        .unwrap();
    let reviewed = live_scope(&f, &waiting)
        .advance_scoped_views(&waiting)
        .unwrap();
    assert_eq!(reviewed.completed, 2);
    let color = Slot::View(Part::Head, Face::Front, false);
    let managed = reviewed.get(color).unwrap().path(&f.folder);
    let raw = fs::read(&managed).unwrap();
    let mut corrupt = raw.clone();
    corrupt[30] ^= 1;
    fs::write(&managed, &corrupt).unwrap();
    let damaged = raw_inventory(&f.folder);
    assert!(
        live_scope(&f, &reviewed)
            .advance_scoped_views(&reviewed)
            .is_err()
    );
    assert_eq!(raw_inventory(&f.folder), damaged);
    fs::write(&managed, &raw).unwrap();
    let handoff = live_scope(&f, &reviewed)
        .advance_scoped_views(&reviewed)
        .unwrap();
    assert_eq!(handoff.completed, 3);

    let inspect = |route: &Route| -> Value {
        let request = serde_json::from_value(json!({
            "projectId":f.scope.project, "id":f.scope.card,"expectedRevision":route.revision
        }))
        .unwrap();
        inspect_handoff(&f.root, &f.scope.project, request).unwrap()
    };
    assert_eq!(inspect(&handoff)["inputsReady"], true);
    let gif = fs::read(&f.source_file).unwrap();
    let mut wrong_source = gif.clone();
    wrong_source[6] ^= 1;
    fs::write(&f.source_file, &wrong_source).unwrap();
    let blocked_source = inspect(&handoff);
    assert_eq!(blocked_source["inputsReady"], false);
    assert_eq!(
        blocked_source["files"][1]["depthPairing"]["status"],
        "matched"
    );
    assert_eq!(
        blocked_source["files"][1]["byteVerification"],
        "sha256Matched"
    );
    assert!(
        blocked_source["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| blocker["code"] == "sourceUnverified")
    );
    assert_eq!(
        live_scope(&f, &handoff)
            .materialize_depth_handoff(&handoff, &f.outside)
            .err()
            .as_deref(),
        Some(SOURCE_UNVERIFIED)
    );
    assert_eq!(fs::read_dir(&f.outside).unwrap().count(), 0);
    fs::write(&f.source_file, gif).unwrap();
    fs::write(&managed, &corrupt).unwrap();
    assert_eq!(inspect(&handoff)["inputsReady"], false);
    assert!(
        live_scope(&f, &handoff)
            .materialize_depth_handoff(&handoff, &f.outside)
            .is_err()
    );
    assert_eq!(fs::read_dir(&f.outside).unwrap().count(), 0);
    fs::write(&managed, &raw).unwrap();
    let (complete, package) = live_scope(&f, &handoff)
        .materialize_depth_handoff(&handoff, &f.outside)
        .unwrap();
    assert_eq!(complete.completed, 4);
    let manifest: Value =
        serde_json::from_slice(&fs::read(package.join("handoff.json")).unwrap()).unwrap();
    assert_eq!(manifest["files"].as_array().unwrap().len(), 16);
    for slot in slots(1) {
        let a = complete.get(slot).unwrap();
        assert_eq!(
            fs::read(package.join(format!("{}.{}", slot.key(), a.extension))).unwrap(),
            fs::read(a.path(&f.folder)).unwrap()
        );
    }
    let previous_delivery = raw_inventory(&package);

    let mut legacy = complete.clone();
    legacy.depth_parents.clear();
    legacy.save(&f.folder).unwrap();
    let old_state = fs::read(f.folder.join(INDEX)).unwrap();
    assert_eq!(Route::open(&f.folder).unwrap(), legacy);
    assert_eq!(fs::read(f.folder.join(INDEX)).unwrap(), old_state);
    assert!(Route::backup_paths(&f.folder).is_ok());
    let old_handoff = legacy.reopen(&f.folder, 3).unwrap();
    let evidence = inspect(&old_handoff);
    assert_eq!(evidence["inputsReady"], false);
    assert_eq!(evidence["files"][1]["byteVerification"], "sha256Matched");
    assert_eq!(
        evidence["files"][1]["depthPairing"]["status"],
        "depthParentUnbound"
    );
    let before = raw_inventory(&f.folder);
    assert!(old_handoff.handoff(&f.folder, &f.outside).is_err());
    assert_eq!(fs::read_dir(&f.outside).unwrap().count(), 1);
    assert_eq!(raw_inventory(&package), previous_delivery);
    assert_eq!(raw_inventory(&f.folder), before);

    let views = old_handoff.reopen(&f.folder, 1).unwrap();
    let head = Slot::View(Part::Head, Face::Front, true);
    assert_eq!(views.depth_pair_state(head, None), DepthPairState::Unbound);
    assert!(views.advance(&f.folder, &f.scope.source).is_err());
    let old_key = views.depth_view_key(head, None).unwrap();
    let preview = live_scope(&f, &views)
        .preview_depth_pair(&old_key, false)
        .unwrap();
    assert!(preview.0.color.is_none() && preview.0.status.contains("never recorded"));
    drop(preview);
    let rebound = live_scope(&f, &views)
        .import_scoped_depth(&views, head, &f.depth)
        .unwrap();
    assert_eq!(rebound.items[&head.key()].len(), 2);
    assert_eq!(rebound.get(head).unwrap().sha256, old_key.sha256);
    assert!(
        live_scope(&f, &rebound)
            .restore_view_version(head, 0, &old_key.sha256, None)
            .is_err()
    );
    let backup_folder = f._tmp.path().join("saved-backup");
    fs::create_dir(&backup_folder).unwrap();
    let backup = projects::Project::open(&f.root)
        .unwrap()
        .backup(&backup_folder)
        .unwrap();
    let portable = projects::Library::at(f._tmp.path().join("portable"))
        .restore(&backup)
        .unwrap();
    assert_ne!(portable.info.id, f.scope.project);
    let portable_folder = portable.root.join("characters").join(&f.scope.card);
    assert_eq!(Route::open(&portable_folder).unwrap(), rebound);
    assert_eq!(
        fs::read(portable_folder.join(INDEX)).unwrap(),
        fs::read(f.folder.join(INDEX)).unwrap()
    );
}

#[test]
fn character_depth_batch_rolls_back_own_new_color_when_later_content_is_unsafe() {
    let f = fixture();
    let slot = Slot::View(Part::Head, Face::Front, true);
    let prepare = |slot, path: &Path| {
        Route::prepare_ingest(slot, path, marked(path).unwrap(), None, None).unwrap()
    };
    let (depth, bytes) = prepare(slot, &f.depth);
    let (color, pixels) = prepare(color_for_depth(slot).unwrap(), &f.color);
    fs::create_dir(f.folder.join(FILES)).unwrap();
    let sentinel = depth.path(&f.folder);
    fs::write(&sentinel, b"untouched existing content").unwrap();
    let before = raw_inventory(&f.folder);
    let _lock = f.route.guard(&f.folder).unwrap();
    assert!(
        f.route
            .record_ingest_set(
                &f.folder,
                &[
                    (slot, &depth, bytes.as_slice()),
                    (color_for_depth(slot).unwrap(), &color, pixels.as_slice())
                ]
            )
            .is_err()
    );
    assert_eq!(raw_inventory(&f.folder), before);
}

#[test]
fn active_native_early_directory_exports_keep_route_and_never_overwrite_package() {
    let f=fixture_with_source(true);
    let ready=all_pairs(&f);
    let reviewing=live_scope(&f,&ready).advance_scoped_views(&ready).unwrap();
    let depth=live_scope(&f,&reviewing).advance_scoped_views(&reviewing).unwrap();
    let inspect=|route:&Route|{
        let req=serde_json::from_value(json!({"projectId":f.scope.project,"id":f.scope.card,
            "expectedRevision":route.revision})).unwrap();
        inspect_handoff(&f.root,&f.scope.project,req).unwrap()
    };
    let call=|mut args:Value|->R<Value>{
        if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(&f.root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(err)?;
            let mut stdin=child.stdin.take().ok_or("Native stdio input is unavailable.")?;
            for frame in [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                    "name":"guided_handoff_export_directory","arguments":args}}),
            ]{writeln!(stdin,"{frame}").map_err(err)?;}
            drop(stdin);
            let out=child.wait_with_output().map_err(err)?;
            if !out.status.success(){return Err("Native project stdio did not exit cleanly.".into());}
            let frame:Value=serde_json::from_slice(out.stdout.split(|b|*b==b'\n')
                .rfind(|line|!line.is_empty()).ok_or("No native early handoff response.")?).map_err(err)?;
            let result:Value=serde_json::from_str(frame["result"]["content"][0]["text"].as_str()
                .ok_or("Missing native early handoff result.")?).map_err(err)?;
            return if result["ok"]==true{Ok(result["data"].clone())}
                else{Err(result["error"]["message"].as_str().unwrap_or("Native handoff rejected.").into())};
        }
        args.as_object_mut().unwrap().remove("mode");
        let req=serde_json::from_value(args).unwrap();
        super::early_handoff_directory::export_current(&f.root,&f.scope.project,req)
    };
    let execute=|route:&Route,count:usize|{
        let note=inspect(route);
        assert_eq!(note["inputsReady"],true);
        assert_eq!(note["directoryExport"]["tool"],"guided_handoff_export_directory");
        let args=note["directoryExport"]["arguments"].clone();
        let before=fs::read(f.folder.join(INDEX)).unwrap();
        let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision-1);
        assert!(call(stale).is_err());
        let mut wrong=args.clone();wrong["expectedReceiptSha256"]=json!("a".repeat(64));
        assert!(call(wrong).unwrap_err().contains("no longer matches"));
        let package=call(args.clone()).unwrap();
        assert_eq!(package["status"],"materialized-exact");
        assert_eq!(package["stageAdvanced"],false);
        assert_eq!(package["startsBlender"],false);
        assert_eq!(package["files"].as_array().unwrap().len(),count);
        let target=f.root.join(package["packageDirectory"].as_str().unwrap());
        let manifest=fs::read(target.join("handoff.json")).unwrap();
        assert_eq!(digest(&manifest),args["expectedReceiptSha256"]);
        for row in package["files"].as_array().unwrap(){
            let bytes=fs::read(target.join(row["name"].as_str().unwrap())).unwrap();
            assert_eq!(digest(&bytes),row["sha256"]);
        }
        assert_eq!(call(args.clone()).unwrap()["status"],"already-intact");
        fs::write(target.join("keep.txt"),b"do not replace").unwrap();
        let unchanged=raw_inventory(&target);
        assert!(call(args).unwrap_err().contains("no file was overwritten"));
        assert_eq!(raw_inventory(&target),unchanged);
        assert_eq!(fs::read(f.folder.join(INDEX)).unwrap(),before);
    };
    assert_eq!(depth.completed,3);
    execute(&depth,16);
    let (mesh,_)=depth.handoff(&f.folder,&f.outside).unwrap();
    assert_eq!(mesh.completed,4);
    let model=f._tmp.path().join("native-mesh.glb");
    fs::write(&model,crate::production::tests::triangles(2)).unwrap();
    let mesh=mesh.ingest(&f.folder,Slot::Mesh(Part::Head,false),&model).unwrap()
        .ingest(&f.folder,Slot::Mesh(Part::Body,false),&model).unwrap();
    let segments=mesh.advance(&f.folder,&f.scope.source).unwrap();
    assert_eq!(segments.completed,5);
    execute(&segments,2);
}

#[test]
fn early_depth_archives_keep_directional_inputs_separate_and_refuse_overwrite() {
    use async_zip::base::read::mem::ZipFileReader;
    use futures_lite::{future::block_on,io::AsyncReadExt};
    let f=fixture_with_source(true);
    let ready=all_pairs(&f);
    let current=live_scope(&f,&ready).advance_scoped_views(&ready).unwrap();
    let route=live_scope(&f,&current).advance_scoped_views(&current).unwrap();
    assert_eq!(route.completed,3);
    let inspect=|r:&Route|inspect_handoff(&f.root,&f.scope.project,serde_json::from_value(json!({
        "projectId":f.scope.project,"id":f.scope.card,"expectedRevision":r.revision})).unwrap()).unwrap();
    let input=inspect(&route);
    assert_eq!(input["depthArchivePrepare"]["tool"],"guided_handoff_archive_prepare");
    let make=|mut args:Value|->R<Value>{
        if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
            use std::process::{Command,Stdio};
            let mut child=Command::new(bin).arg("--project-mcp").arg(&f.root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(err)?;
            let mut stdin=child.stdin.take().ok_or("Native stdio input is unavailable.")?;
            for frame in [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"guided_handoff_archive_prepare","arguments":args}}),
            ]{writeln!(stdin,"{frame}").map_err(err)?;}
            drop(stdin);
            let out=child.wait_with_output().map_err(err)?;
            if !out.status.success(){return Err("Native project stdio did not exit cleanly.".into());}
            let frame:Value=serde_json::from_slice(out.stdout.split(|b|*b==b'\n').rfind(|l|!l.is_empty()).unwrap()).map_err(err)?;
            let result:Value=serde_json::from_str(frame["result"]["content"][0]["text"].as_str().unwrap()).map_err(err)?;
            return if result["ok"]==true {Ok(result["data"].clone())}
                else {Err(result["error"]["message"].as_str().unwrap().into())};
        }
        args.as_object_mut().unwrap().remove("mode");
        let req=serde_json::from_value(args).map_err(err)?;
        super::early_handoff_directory::prepare_depth_archives(&f.root,&f.scope.project,req)
    };
    let args=input["depthArchivePrepare"]["arguments"].clone();
    let index=fs::read(f.folder.join(INDEX)).unwrap();
    let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision-1);
    assert!(make(stale).is_err());
    let mut wrong=args.clone();wrong["expectedReceiptSha256"]=json!("a".repeat(64));
    assert!(make(wrong).is_err());
    assert!(!f.folder.join("depth-archives").exists());
    let pair=make(args.clone()).unwrap();
    assert_eq!(pair["stageAdvanced"],false);
    assert_eq!(pair["startsBlender"],false);
    assert_eq!(pair["uploaded"],false);
    assert_eq!(pair["status"],"materialized-exact");
    let path=f.root.join(pair["packageDirectory"].as_str().unwrap());
    assert_eq!(fs::read_dir(&path).unwrap().count(),3);
    let archive_rows=pair["archives"].as_array().unwrap();
    assert_eq!(archive_rows.len(),2);
    for (part,zip) in [(Part::Head,"head-depth.zip"),(Part::Body,"body-depth.zip")] {
        let bytes=fs::read(path.join(zip)).unwrap();
        let record=archive_rows.iter().find(|x|x["name"]==zip).unwrap();
        assert_eq!(digest(&bytes),record["sha256"]);
        let reader=block_on(ZipFileReader::new(bytes)).unwrap();
        assert_eq!(reader.file().entries().len(),4);
        for (i,face) in [Face::Front,Face::Back,Face::Left,Face::Right].into_iter().enumerate() {
            let expected=route.get(Slot::View(part,face,true)).unwrap();
            assert_eq!(reader.file().entries()[i].filename().as_bytes(),format!("{}.png",face.key()).as_bytes());
            let content=block_on(async {
                let mut item=reader.reader_with_entry(i).await.unwrap();let mut bytes=Vec::new();
                item.read_to_end(&mut bytes).await.unwrap();bytes
            });
            assert_eq!(content,fs::read(expected.path(&f.folder)).unwrap());
        }
    }
    assert_eq!(make(args.clone()).unwrap()["status"],"already-intact");
    assert_eq!(fs::read(f.folder.join(INDEX)).unwrap(),index);
    let zip=path.join("head-depth.zip");
    let mut changed=fs::read(&zip).unwrap();changed[12]^=1;fs::write(&zip,&changed).unwrap();
    assert!(make(args).unwrap_err().contains("no files were overwritten"));
    assert_eq!(fs::read(zip).unwrap(),changed);
    assert_eq!(fs::read(f.folder.join(INDEX)).unwrap(),index);
}

#[test]
fn segmentation_archive_replays_the_two_distinct_accepted_glbs_without_blender() {
    use async_zip::base::read::mem::ZipFileReader;
    use futures_lite::{future::block_on,io::AsyncReadExt};
    let f=fixture_with_source(true);
    let ready=all_pairs(&f);
    let checking=live_scope(&f,&ready).advance_scoped_views(&ready).unwrap();
    let depth=live_scope(&f,&checking).advance_scoped_views(&checking).unwrap();
    let (mesh,_)=depth.handoff(&f.folder,&f.outside).unwrap();
    let path=f._tmp.path().join("head.glb");
    let body=f._tmp.path().join("body.glb");
    fs::write(&path,crate::production::tests::triangles(2)).unwrap();
    fs::write(&body,crate::production::tests::triangles(3)).unwrap();
    let route=mesh.ingest(&f.folder,Slot::Mesh(Part::Head,false),&path).unwrap()
        .ingest(&f.folder,Slot::Mesh(Part::Body,false),&body).unwrap()
        .advance(&f.folder,&f.scope.source).unwrap();
    assert_eq!(route.completed,5);
    let inspected=inspect_handoff(&f.root,&f.scope.project,serde_json::from_value(json!({
        "projectId":f.scope.project,"id":f.scope.card,"expectedRevision":route.revision})).unwrap()).unwrap();
    assert_eq!(inspected["segmentationArchivePrepare"]["tool"],"guided_handoff_archive_prepare");
    let call=|mut args:Value|->R<Value>{
        if let Some(bin)=std::env::var_os("AETHERFLOW_QA_REVIEW_BINARY"){
            use std::process::{Command,Stdio};
            let mut client=Command::new(bin).arg("--project-mcp").arg(&f.root)
                .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().map_err(err)?;
            let mut in_pipe=client.stdin.take().ok_or("No stdio input pipe.")?;
            for frame in [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"guided_handoff_archive_prepare","arguments":args}})
            ]{writeln!(in_pipe,"{frame}").map_err(err)?;}
            drop(in_pipe);
            let out=client.wait_with_output().map_err(err)?;
            if !out.status.success(){return Err("Native project stdio did not exit cleanly.".into());}
            let frame:Value=serde_json::from_slice(out.stdout.split(|b|*b==b'\n').rfind(|r|!r.is_empty()).unwrap()).map_err(err)?;
            let result:Value=serde_json::from_str(frame["result"]["content"][0]["text"].as_str().unwrap()).map_err(err)?;
            return if result["ok"]==true {Ok(result["data"].clone())}else{Err(result["error"]["message"].as_str().unwrap().into())};
        }
        args.as_object_mut().unwrap().remove("mode");
        let req=serde_json::from_value(args).map_err(err)?;
        super::early_handoff_directory::prepare_segmentation_archive(&f.root,&f.scope.project,req)
    };
    let args=inspected["segmentationArchivePrepare"]["arguments"].clone();
    let production_before=fs::read(f.folder.join(INDEX)).unwrap();
    let mut stale=args.clone();stale["expectedRevision"]=json!(route.revision-1);
    assert!(call(stale).is_err());
    let mut bad=args.clone();bad["expectedReceiptSha256"]=json!("a".repeat(64));assert!(call(bad).is_err());
    assert!(!f.folder.join("segmentation-archives").exists());
    let result=call(args.clone()).unwrap();
    assert_eq!(result["startsBlender"],false);
    assert_eq!(result["uploaded"],false);
    assert_eq!(result["stageAdvanced"],false);
    let zip=f.root.join(result["packageDirectory"].as_str().unwrap()).join(result["archive"]["name"].as_str().unwrap());
    let actual=fs::read(&zip).unwrap();assert_eq!(digest(&actual),result["archive"]["sha256"]);
    let reader=block_on(ZipFileReader::new(actual.clone())).unwrap();
    assert_eq!(reader.file().entries().len(),2);
    for (i,(name,part)) in [("head.glb",Part::Head),("body.glb",Part::Body)].into_iter().enumerate(){
        assert_eq!(reader.file().entries()[i].filename().as_bytes(),name.as_bytes());
        let contents=block_on(async{
            let mut entry=reader.reader_with_entry(i).await.unwrap();
            let mut data=Vec::new();entry.read_to_end(&mut data).await.unwrap();data
        });
        let pinned=route.get(Slot::Mesh(part,false)).unwrap();
        assert_eq!(digest(&contents),pinned.sha256);
        assert_eq!(contents,fs::read(pinned.path(&f.folder)).unwrap());
    }
    assert_eq!(call(args.clone()).unwrap()["status"],"already-intact");
    let mut changed=actual;changed[12]^=1;fs::write(&zip,&changed).unwrap();
    assert!(call(args).unwrap_err().contains("no files were overwritten"));
    assert_eq!(fs::read(&zip).unwrap(),changed);
    assert_eq!(fs::read(f.folder.join(INDEX)).unwrap(),production_before);
}

pub(crate) fn appearance_history_fixture() -> (tempfile::TempDir, ViewPromptScope, Route) {
    let f=fixture();
    let c=Slot::View(Part::Head,Face::Front,false);
    let depth=Slot::View(Part::Head,Face::Front,true);
    let route=f.route.ingest(&f.folder,c,&f.color).unwrap()
        .ingest(&f.folder,depth,&f.depth).unwrap()
        .ingest(&f.folder,c,&f.other_color).unwrap()
        .ingest(&f.folder,depth,&f.depth).unwrap()
        .ingest(&f.folder,depth,&f.other_depth).unwrap();
    let scope=live_scope(&f,&route);
    (f._tmp,scope,route)
}

pub(crate) fn character_mesh_inbox_fixture() -> (tempfile::TempDir, ViewPromptScope, Route) {
    let f = fixture();
    let ready = all_pairs(&f);
    let check = live_scope(&f,&ready).advance_scoped_views(&ready).unwrap();
    let export = live_scope(&f,&check).advance_scoped_views(&check).unwrap();
    let (mesh,_) = export.handoff(&f.folder,&f.outside).unwrap();
    assert_eq!(mesh.completed,4);
    let scope=live_scope(&f,&mesh);
    (f._tmp,scope,mesh)
}

pub(crate) fn empty_view_replay_fixture() -> (tempfile::TempDir, ViewPromptScope, Route, PathBuf, PathBuf) {
    let f = fixture();
    (f._tmp, f.scope, f.route, f.color, f.depth)
}
