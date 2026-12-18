use super::*;
use crate::production::Route;

const EDIT_PACKED_MAP: &str = r#"
import bpy, json, struct, sys, zlib
from pathlib import Path

model, mode, folder, hue = sys.argv[sys.argv.index('--') + 1:]
model, folder, hue = Path(model), Path(folder), int(hue)
assert 'FINISHED' in bpy.ops.wm.open_mainfile(filepath=str(model), load_ui=False, use_scripts=False)
materials = {m.name: m for o in bpy.context.scene.objects if o.type == 'MESH' for m in o.data.materials if m}
targets = []
for name, material in sorted(materials.items()):
    if not material.use_nodes:
        continue
    for shader in material.node_tree.nodes:
        if shader.type != 'BSDF_PRINCIPLED':
            continue
        base = shader.inputs.get('Base Color')
        if not base or len(base.links) != 1:
            continue
        node = base.links[0].from_node
        if node.type != 'TEX_IMAGE' or not node.image or not node.image.packed_file or node.image.source != 'FILE':
            continue
        if sum(len(output.links) for output in node.outputs) != 1:
            continue
        targets.append((name, node))
assert targets, 'Need a genuine connected packed Base Color to exercise.'
name, node = targets[0]
src = node.image
w, h = src.size
assert 1 <= w <= 32 and 1 <= h <= 32, (w, h)
alpha = list(src.pixels)[3::4]
def chunk(kind, payload):
    return struct.pack('>I',len(payload)) + kind + payload + struct.pack('>I',zlib.crc32(kind+payload)&0xffffffff)

if mode == 'edit':
    # Preserve every source alpha sample. Only the selected packed color map
    # changes; no UV, geometry, rig, other material, texture node or socket edit.
    rows = b''.join(b'\0' + b''.join(bytes((hue, 217 - hue, 47, round(255*alpha[y*w+x])))
                                    for x in range(w)) for y in reversed(range(h)))
    path = folder / ('edit-' + str(hue) + '.png')
    path.write_bytes(b'\x89PNG\r\n\x1a\n'+chunk(b'IHDR',struct.pack('>IIBBBBB',w,h,8,6,0,0,0))+
                     chunk(b'IDAT',zlib.compress(rows))+chunk(b'IEND',b''))
    replacement = bpy.data.images.load(str(path), check_existing=False)
    replacement.colorspace_settings.name = src.colorspace_settings.name
    replacement.name = 'Local_QA_Color_' + str(hue)
    replacement.pack()
    assert replacement.packed_file and bytes(replacement.packed_file.data) == path.read_bytes()
    node.image = replacement
elif mode == 'pack-mask-candidate':
    path = model.parent / "verified-return-pixels.png"
    assert path.is_file()
    replacement = bpy.data.images.load(str(path), check_existing=False)
    replacement.colorspace_settings.name = src.colorspace_settings.name
    replacement.name = "Local_QA_Masked_Return"
    replacement.pack()
    assert replacement.packed_file and bytes(replacement.packed_file.data) == path.read_bytes()
    node.image = replacement
elif mode == 'geometry':
    mesh = next(o for o in bpy.context.scene.objects if o.type == 'MESH')
    mesh.data.vertices[0].co.x += 1.125
else:
    assert mode == 'read', mode
if mode != 'read':
    assert 'FINISHED' in bpy.ops.wm.save_as_mainfile(filepath=str(model), check_existing=False)
else:
    image = node.image
    (folder/'reopened.png').write_bytes(bytes(image.packed_file.data))
    print(json.dumps({'material':name,'size':list(image.size),'alphaRange':[min(alpha),max(alpha)],'blender':bpy.app.version_string},sort_keys=True))
"#;

fn clone_fixture(source: &Path, target: &Path) {
    fs::create_dir(target).unwrap();
    for entry in fs::read_dir(source).unwrap().map(Result::unwrap) {
        let kind = entry.file_type().unwrap();
        let to = target.join(entry.file_name());
        if kind.is_dir() {
            clone_fixture(&entry.path(), &to);
        } else {
            assert!(
                kind.is_file(),
                "Use a sealed disposable fixture without links."
            );
            fs::copy(entry.path(), to).unwrap();
        }
    }
}

fn stock_edit(mode: &str, model: &Path, root: &Path, hue: u8) -> Option<Vec<u8>> {
    let blender =
        PathBuf::from(std::env::var_os("AETHERFLOW_BLENDER").expect("Use stock Blender 5.3.1"));
    assert!(blender.is_absolute() && blender.is_file());
    let scratch = tempfile::Builder::new()
        .prefix("stock-texture-")
        .tempdir_in(root)
        .unwrap();
    let script = scratch.path().join("independent-edit.py");
    fs::write(&script, EDIT_PACKED_MAP).unwrap();
    let out = Command::new(blender)
        .current_dir(scratch.path())
        .args([
            "--background",
            "--factory-startup",
            "--disable-autoexec",
            "--threads",
            "1",
            "--python-exit-code",
            "2",
            "--python",
        ])
        .arg(script)
        .arg("--")
        .arg(model)
        .arg(mode)
        .arg(scratch.path())
        .arg(hue.to_string())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    match mode {
        "edit" => Some(fs::read(scratch.path().join(format!("edit-{hue}.png"))).unwrap()),
        "read" => Some(fs::read(scratch.path().join("reopened.png")).unwrap()),
        _ => None,
    }
}

fn read_scope(root: &Path) -> Scope {
    let (path, info) = projects::inspect_project(root).unwrap();
    Scope {
        root: path,
        id: info.id,
    }
}

#[test]
fn native_character_workbench_folder_apis_do_not_create_a_copy_outside_texture_repair() {
    let t = tempfile::tempdir().unwrap();
    let scope = fixture(&t.path().join("fresh-project"), "project-AABBCCDDEEFF");
    let dir = scope.root.join("characters").join(CHAR);
    fs::create_dir_all(&dir).unwrap();
    let out = t.path().join("exports");
    fs::create_dir(&out).unwrap();
    let initial = Route::open(&dir).unwrap();
    assert!(
        initial
            .prepare_character_correction(&dir, &out)
            .err()
            .unwrap()
            .contains("Open Texture repair")
    );
    assert!(initial.submit_character_correction(&dir, &out).is_err());
    assert!(initial.character_correction_review().is_none());
    assert!(fs::read_dir(out).unwrap().next().is_none());
    assert!(!dir.join("production.json").exists());
}

#[test]
#[ignore = "uses a frozen genuinely approved Stage 14 fixture and stock Blender 5.3.1 for the disposable local edit and audit"]
fn native_character_workbench_real_edit_reopens_audits_and_keeps_exact_versions() {
    let seed = PathBuf::from(
        std::env::var_os("AETHERFLOW_STAGE14_FIXTURE")
            .expect("Use a sealed genuine Stage 14 project"),
    );
    let cid = std::env::var("AETHERFLOW_STAGE14_CARD").expect("Use its exact Character ID");
    let t = tempfile::tempdir().unwrap();
    clone_fixture(&seed, &t.path().join("primary"));
    let s = read_scope(&t.path().join("primary"));
    let dir = s.root.join("characters").join(&cid);
    let initial = Route::open(&dir).unwrap();
    assert_eq!(initial.completed, 13);
    let source = initial.character_workbench_source_id().unwrap().to_owned();
    let original = dir.join("production-files").join(format!("{source}.blend"));
    let baseline = fs::read(&original).unwrap();
    let before = hashes(&s.root);
    let outside = t.path().join("external working folders Юки");
    fs::create_dir(&outside).unwrap();

    assert!(initial.prepare_character_correction(&dir, &s.root).is_err());
    let copy = initial
        .prepare_character_correction(&dir, &outside)
        .unwrap();
    assert!(copy.current_for(&s.root, &s.id, &cid, initial.revision));
    assert!(!copy.current_for(&s.root, &s.id, &cid, initial.revision + 1));
    assert!(!copy.current_for(&s.root, "project-NOTTHISOWNER", &cid, initial.revision));
    let model = copy.directory.join("working.blend");
    assert_eq!(fs::read(&model).unwrap(), baseline);
    assert_eq!(fs::read_dir(&copy.directory).unwrap().count(), 2);
    assert_eq!(hashes(&s.root), before);
    assert!(
        initial
            .submit_character_correction(&dir, &copy.directory)
            .err()
            .unwrap()
            .contains("Save a texture change")
    );
    assert!(initial.submit_character_correction(&dir, &outside).is_err());

    let action = copy.check_editor(&initial).unwrap().test_handoff().unwrap();
    let expected_exe = PathBuf::from(std::env::var_os("AETHERFLOW_BLENDER").unwrap())
        .canonicalize()
        .unwrap();
    assert_eq!(action.executable, expected_exe);
    assert_eq!(action.directory, copy.directory);
    assert_eq!(
        action.args,
        vec![
            "--disable-autoexec".into(),
            "--threads".into(),
            "1".into(),
            model.clone().into_os_string()
        ]
    );
    assert_eq!(hashes(&s.root), before);
    let verified = copy.check_editor(&initial).unwrap();
    fs::write(
        copy.directory.join("unexpected-sibling"),
        b"only in this disposable copy",
    )
    .unwrap();
    assert!(verified.test_handoff().is_err());
    assert!(copy.check_editor(&initial).is_err());

    let wrong = initial
        .prepare_character_correction(&dir, &outside)
        .unwrap();
    let manifest = wrong.directory.join("character-workbench.json");
    let mut value: J = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
    value["character"] = json!("character-WRONGS");
    fs::write(&manifest, serde_json::to_vec(&value).unwrap()).unwrap();
    assert!(wrong.check_editor(&initial).is_err());
    assert!(
        initial
            .submit_character_correction(&dir, &wrong.directory)
            .is_err()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let wrong = initial
            .prepare_character_correction(&dir, &outside)
            .unwrap();
        let editable = wrong.directory.join("working.blend");
        fs::remove_file(&editable).unwrap();
        symlink(&original, &editable).unwrap();
        assert!(wrong.check_editor(&initial).is_err());
        assert!(
            initial
                .submit_character_correction(&dir, &wrong.directory)
                .is_err()
        );
        fs::remove_file(&editable).unwrap();
        fs::hard_link(&original, &editable).unwrap();
        assert!(
            initial
                .submit_character_correction(&dir, &wrong.directory)
                .is_err()
        );
        fs::remove_file(&editable).unwrap();
        let link = outside.join("directory-link");
        symlink(&wrong.directory, &link).unwrap();
        assert!(initial.submit_character_correction(&dir, &link).is_err());
    }

    let geometry = initial
        .prepare_character_correction(&dir, &outside)
        .unwrap();
    stock_edit(
        "geometry",
        &geometry.directory.join("working.blend"),
        &outside,
        0,
    );
    let error = initial
        .submit_character_correction(&dir, &geometry.directory)
        .err()
        .unwrap();
    assert!(error.contains("changed geometry"), "{error}");
    assert_eq!(hashes(&s.root), before);

    let submit = |route: &Route, hue| {
        let copy = route.prepare_character_correction(&dir, &outside).unwrap();
        let edited = copy.directory.join("working.blend");
        let png = stock_edit("edit", &edited, &outside, hue).unwrap();
        assert!(
            copy.check_editor(route).is_err(),
            "only fresh prepared bytes can initiate an editor"
        );
        let actual = route
            .submit_character_correction(&dir, &copy.directory)
            .unwrap();
        let pending = actual.pending_character_correction().unwrap();
        assert_eq!(actual.revision, route.revision + 1);
        assert_eq!(actual.completed, 13);
        // Audit output is the exact manually saved BLEND, not the preview.
        let storage = pending.model.path(&dir);
        assert_eq!(fs::read(&storage).unwrap(), fs::read(&edited).unwrap());
        assert_ne!(pending.model.sha256, pending.preview.sha256);
        assert_eq!(stock_edit("read", &storage, &outside, 0).unwrap(), png);
        let state = actual.character_correction_review().unwrap();
        let preview = actual.preview_character_correction(&dir, &state).unwrap();
        assert!(preview.triangles > 0);
        assert_eq!(fs::read(&original).unwrap(), baseline);
        (actual, state, storage)
    };
    let (a, a_review, a_path) = submit(&initial, 47);
    assert!(a.accepted_character_correction().is_none());
    let a_bytes = fs::read(&a_path).unwrap();
    let reject = a
        .decide_character_correction(&dir, &a_review, false)
        .unwrap();
    assert!(reject.pending_character_correction().is_none());
    assert!(reject.accepted_character_correction().is_none());
    assert_eq!(fs::read(&a_path).unwrap(), a_bytes);

    let (b, b_review, b_path) = submit(&reject, 139);
    assert_ne!(a_review, b_review);
    let before_approval = hashes(&s.root);
    assert!(
        b.decide_character_correction(&dir, &a_review, true)
            .is_err()
    );
    assert_eq!(hashes(&s.root), before_approval);
    let b_bytes = fs::read(&b_path).unwrap();
    let mut corrupt = b_bytes.clone();
    corrupt[24] ^= 1;
    fs::write(&b_path, &corrupt).unwrap();
    let damaged = hashes(&s.root);
    assert!(
        b.decide_character_correction(&dir, &b_review, true)
            .is_err()
    );
    assert!(b.preview_character_correction(&dir, &b_review).is_err());
    assert_eq!(hashes(&s.root), damaged);
    fs::write(&b_path, &b_bytes).unwrap();
    let b = b
        .decide_character_correction(&dir, &b_review, true)
        .unwrap();
    assert!(b.pending_character_correction().is_none());
    assert_eq!(
        b.accepted_character_correction().unwrap().model.sha256,
        b_review.model_sha256
    );
    assert_eq!(b.completed, 13);
    assert!(b.texture_candidate().is_none());
    assert_eq!(fs::read(&a_path).unwrap(), a_bytes);
    assert_eq!(fs::read(&b_path).unwrap(), b_bytes);
    assert_eq!(fs::read(&original).unwrap(), baseline);
    let saved = Route::open(&dir).unwrap();
    assert_eq!(saved, b);

    let (c, c_review, c_path) = submit(&b, 204);
    assert_eq!(
        c.accepted_character_correction().unwrap().model.sha256,
        b_review.model_sha256
    );
    let c_bytes = fs::read(&c_path).unwrap();
    let retained = c
        .decide_character_correction(&dir, &c_review, false)
        .unwrap();
    assert!(retained.pending_character_correction().is_none());
    assert_eq!(
        retained
            .accepted_character_correction()
            .unwrap()
            .model
            .sha256,
        b_review.model_sha256
    );
    assert_eq!(retained.completed, 13);
    assert!(retained.texture_candidate().is_none());

    let backup_dir = t.path().join("backup");
    fs::create_dir(&backup_dir).unwrap();
    let backup = projects::Project::open(&s.root)
        .unwrap()
        .backup(&backup_dir)
        .unwrap();
    let restored = projects::Library::at(t.path().join("portable"))
        .restore(&backup)
        .unwrap();
    assert_ne!(restored.info.id, s.id);
    let restored_dir = restored.root.join("characters").join(&cid);
    let restored_route = Route::open(&restored_dir).unwrap();
    assert_eq!(restored_route.completed, 13);
    assert_eq!(
        restored_route
            .accepted_character_correction()
            .unwrap()
            .model
            .sha256,
        b_review.model_sha256
    );
    for (file, expected) in [
        (&a_path, &a_bytes),
        (&b_path, &b_bytes),
        (&c_path, &c_bytes),
        (&original, &baseline),
    ] {
        assert_eq!(
            &fs::read(restored_dir.join(file.strip_prefix(&dir).unwrap())).unwrap(),
            expected
        );
    }
}

#[test]
fn typed_operation_dispatch_rejects_unscoped_modes_and_unverified_completion() {
    let t=tempfile::tempdir().unwrap();
    let s=fixture(&t.path().join("fresh"),"project-AABBCCDDEEFF");
    let hash="a".repeat(64);
    let start=json!({"mode":"generic","projectId":s.id,"id":CHAR,"expectedRevision":1,
        "artifactId":hash,"expectedSourceHash":hash,"note":"User-approved cloth edit","targetObjects":["Cloth"]});
    let before=hashes(&s.root);
    call(&s,"operation_begin",start,Some("only"));
    let finish=json!({"mode":"character-texture","projectId":s.id,"id":CHAR,"expectedRevision":1,
        "action":"complete","operationId":hash});
    call(&s,"operation_finish",finish,Some("audited and filed for review"));
    assert_eq!(hashes(&s.root),before);
}

#[test]
#[ignore = "requires genuinely prepared Stage 14 fixture and stock Blender 5.3.1 for exact packed edits and independent audit"]
fn typed_operation_places_verified_texture_candidate_without_changing_approved_master() {
    use crate::glb;
    use std::collections::BTreeSet;
    let source=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").expect("Use genuine Stage 14 fixture"));
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").expect("Use the exact fixture card");
    let t=tempfile::tempdir().unwrap();
    let project=t.path().join("disposable");
    clone_fixture(&source,&project);
    let s=read_scope(&project);
    let dir=s.root.join("characters").join(&cid);
    let initial=Route::open(&dir).unwrap();
    assert_eq!(initial.completed,13);
    let source=initial.character_workbench_source_id().unwrap().to_owned();
    let original=dir.join("production-files").join(format!("{source}.blend"));
    let baseline=fs::read(&original).unwrap();
    let context=call(&s,"model_workbench_get_context",json!({"id":cid,"projectId":s.id,
        "expectedRevision":initial.revision,"artifactId":source}),None);
    let preview=context["source"]["previewSha256"].as_str().unwrap();
    let scene=glb::load(&dir.join("production-files").join(format!("{preview}.glb"))).unwrap();
    let targets=scene.parts.iter().filter_map(|part|part.owner.as_ref().map(|(_,name)|name.to_string()))
        .collect::<BTreeSet<_>>();
    assert!(!targets.is_empty());
    let request=json!({"mode":"character-texture","projectId":s.id,"id":cid,
        "expectedRevision":initial.revision,"artifactId":source,"expectedSourceHash":source,
        "note":"Lab fixture: replace only packed Base Color.","targetObjects":targets});
    let opened=call(&s,"operation_begin",request.clone(),None);
    assert_eq!(opened["status"],"editing");
    assert_eq!(opened["reviewApproved"],false);
    assert_eq!(opened["submitted"],false);
    assert_eq!(Route::open(&dir).unwrap().revision,initial.revision);
    let same=call(&s,"operation_begin",request,None);
    assert_eq!(same["idempotent"],true);
    assert_eq!(opened["operationId"],same["operationId"]);
    let relative=PathBuf::from(opened["workingCopy"]["relativePath"].as_str().unwrap());
    assert!(!relative.is_absolute() && !relative.components().any(|part|part==std::path::Component::ParentDir));
    let work=s.root.join(relative);
    let checkpoint=s.root.join(opened["checkpoint"]["relativePath"].as_str().unwrap());
    assert_eq!(fs::read(&work).unwrap(),baseline);
    assert_eq!(fs::read(&checkpoint).unwrap(),baseline);
    stock_edit("edit",&work,t.path(),83).unwrap();
    let finish=json!({"mode":"character-texture","projectId":s.id,"id":cid,
        "expectedRevision":initial.revision,"action":"submit-for-review","operationId":opened["operationId"]});
    let pending=call(&s,"operation_finish",finish.clone(),None);
    assert_eq!(pending["status"],"pending-review");
    assert_eq!(pending["reviewApproved"],false);
    assert_ne!(pending["candidateArtifactId"],source);
    let state=Route::open(&dir).unwrap();
    assert_eq!(state.completed,initial.completed);
    assert_eq!(state.character_workbench_source_id(),Some(source.as_str()));
    assert_eq!(fs::read(&checkpoint).unwrap(),baseline);
    assert_eq!(fs::read(&original).unwrap(),baseline);
    let files=hashes(&s.root);
    let replay=call(&s,"operation_finish",finish,None);
    assert_eq!(replay["candidateArtifactId"],pending["candidateArtifactId"]);
    assert_eq!(replay["idempotent"],true);
    assert_eq!(hashes(&s.root),files);
}

#[test]
#[ignore="requires the exact genuinely approved native Texture repair fixture"]
fn prepare_character_workbench_request_keeps_the_source_and_all_color_pins_portable(){
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp=tempfile::tempdir().unwrap();
    let folder=tmp.path().join("native-brief");
    clone_fixture(&seed,&folder);
    let s=read_scope(&folder);
    let dir=s.root.join("characters").join(&cid);
    let start=Route::open(&dir).unwrap();
    assert_eq!(start.completed,13);
    let source=start.character_workbench_source_id().unwrap().to_owned();
    let original=dir.join("production-files").join(format!("{source}.blend"));
    let baseline=fs::read(&original).unwrap();
    const TOOL:&str="model_workbench_prepare_request";
    let requested=json!({"projectId":s.id,"id":cid,"expectedRevision":start.revision,
        "artifactId":source,"purpose":"textures","note":"Mark the left edge but keep the source untouched."});
    let before=hashes(&s.root);
    for (field,value,message) in [
        ("artifactId",json!("1".repeat(64)),"active rigged-model"),
        ("expectedRevision",json!(start.revision+1),"revision changed"),
        ("purpose",json!("weights"),"schema"),
        ("assetJobId",json!("job-Extra"),"schema"),
    ]{
        let mut bad=requested.clone();
        bad[field]=value;
        let envelope=rpc(&s,"tools/call",json!({"name":TOOL,"arguments":bad}));
        assert_eq!(envelope["isError"],true,"{message}: {envelope:?}");
        assert_eq!(hashes(&s.root),before);
    }
    let prepared=call(&s,TOOL,requested.clone(),None);
    assert_eq!(prepared["sourceChanged"],false);
    assert_eq!(prepared["launchesAgent"],false);
    assert_eq!(prepared["startsBlender"],false);
    assert_eq!(prepared["stageAdvanced"],false);
    assert_eq!(prepared["approved"],false);
    let doc=PathBuf::from(prepared["requestFile"].as_str().unwrap());
    assert!(s.root.join(&doc).starts_with(&dir));
    let note=fs::read(s.root.join(&doc)).unwrap();
    assert_eq!(note,prepared["markdown"].as_str().unwrap().as_bytes());
    assert_eq!(format!("{:x}",sha2::Sha256::digest(&note)),prepared["requestSha256"]);
    let ctx=&prepared["context"];
    assert_eq!(ctx["source"]["artifactId"],source);
    assert!(!ctx["originalColorReferences"].as_array().unwrap().is_empty());
    assert_eq!(ctx["currentColorViews"].as_array().unwrap().len(),8);
    assert!(ctx["currentColorViews"].as_array().unwrap().iter().all(|row|row["slot"].as_str().unwrap().starts_with("reference-")));
    assert!(ctx["acceptedTextureReferences"].is_array());
    assert!(!prepared["markdown"].as_str().unwrap().contains(s.root.to_str().unwrap()));
    let current=Route::open(&dir).unwrap();
    assert_eq!(current.completed,13);
    assert_eq!(current.character_workbench_source_id(),Some(source.as_str()));
    assert_eq!(fs::read(&original).unwrap(),baseline);
    assert!(Route::backup_paths(&dir).unwrap().iter().any(|p|p==&s.root.join(&doc)));
    let repeat_at=hashes(&s.root);
    let mut replay=requested;
    replay["expectedRevision"]=json!(current.revision);
    assert_eq!(call(&s,TOOL,replay.clone(),None)["replayed"],true);
    assert_eq!(hashes(&s.root),repeat_at);
    let project=projects::Project::open(&s.root).unwrap();
    let library=projects::Library::at(tmp.path().join("backup-library"));
    let snapshot=library.backup(&project,None).unwrap();
    let restored=library.restore(&snapshot).unwrap();
    assert_eq!(fs::read(restored.root.join(&doc)).unwrap(),note);
    assert_eq!(Route::open(&restored.root.join("characters").join(&cid)).unwrap(),current);
    let selected=ctx["currentColorViews"][0]["image"]["file"].as_str().unwrap();
    let ref_file=s.root.join(selected);
    let mut tampered=fs::read(&ref_file).unwrap();
    tampered[32]^=1;fs::write(&ref_file,tampered).unwrap();
    let damaged=hashes(&s.root);
    call(&s,TOOL,replay,Some("SHA-256 check"));
    assert_eq!(hashes(&s.root),damaged);
    assert_eq!(fs::read(s.root.join(doc)).unwrap(),note);
}

#[test]
#[ignore = "requires stock Blender and the saved Stage14 Character fixture"]
fn exact_character_inspection_uses_the_active_blend_and_leaves_every_project_file() {
    let seed = PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid = std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("native-inspection");
    clone_fixture(&seed, &project);
    let s = read_scope(&project);
    let root = s.root.join("characters").join(&cid);
    let route = Route::open(&root).unwrap();
    let id = route.character_workbench_source_id().unwrap();
    let before = hashes(&s.root);
    let inspect = |revision, artifact| crate::production::inspect_character_workbench(
        &s.root, &s.id, &cid, revision, artifact
    );
    for (revision, artifact) in [(route.revision+1,id),(route.revision,"wrong-artifact")] {
        assert!(inspect(revision,artifact).is_err());
        assert_eq!(hashes(&s.root),before);
    }
    let opened = inspect(route.revision,id).unwrap();
    assert_eq!(opened.inspection.source_sha256,id);
    assert_eq!(opened.source,root.join("production-files").join(format!("{id}.blend")));
    assert_eq!(opened.inspection.triangles,4);
    assert!(opened.inspection.materials.iter().any(|m| m.bindings.iter().any(|b|
        b.payload_sha256.is_some() && b.width.is_some() && b.height.is_some())));
    assert_eq!(opened.scene.triangles,4);
    assert_eq!(hashes(&s.root),before);
    let mut bytes=fs::read(&opened.source).unwrap();
    let i=bytes.len()-1;bytes[i]^=1;
    fs::write(&opened.source,bytes).unwrap();
    let tampered=hashes(&s.root);
    assert!(inspect(route.revision,id).is_err());
    assert_eq!(hashes(&s.root),tampered);
}

#[test]
#[ignore = "requires stock Blender and saved Stage14 Character texture fixture"]
fn character_brush_scratch_packet_keeps_exact_original_and_paints_only_the_mask() {
    use crate::workbench::{MapRole, MapStatus};
    use crate::workbench_brush::{Mode, Pixel, Stroke};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let temp=tempfile::tempdir().unwrap();
    let fixture=temp.path().join("owned");
    clone_fixture(&seed,&fixture);
    let s=read_scope(&fixture);
    let folder=s.root.join("characters").join(&cid);
    let route=Route::open(&folder).unwrap();
    let artifact=route.character_workbench_source_id().unwrap();
    let scope=crate::production::inspect_character_workbench(
        &s.root,&s.id,&cid,route.revision,artifact
    ).unwrap();
    let row=scope.inspection.materials.iter().find(|m|m.name=="OfflineTexture_head").unwrap();
    let raw=row.bindings.iter().find(|b|b.channel==MapRole::BaseColor).unwrap();
    assert_eq!(raw.status,MapStatus::Verified);
    let map=raw.payload_sha256.as_deref().unwrap();
    let points=[Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:8,y:8}]}];
    let before=hashes(&s.root);
    let prepare=|revision,digest:&str,pts:&[Stroke]|crate::production::character_texture_package::prepare_character_texture_map(
        &s.root,&s.id,&cid,revision,artifact,"OfflineTexture_head",MapRole::BaseColor,digest,pts
    );
    assert!(prepare(route.revision+1,map,&points).is_err());
    assert!(prepare(route.revision,&"a".repeat(64),&points).is_err());
    assert_eq!(hashes(&s.root),before);
    let p=prepare(route.revision,map,&points).unwrap();
    assert_eq!(p.manifest["selectedPixels"],5);
    assert_eq!(p.manifest["source"]["artifactId"],artifact);
    assert_eq!(p.manifest["stageAdvanced"],false);
    assert_eq!(p.manifest["startsAgent"],false);
    let read=|kind:&str|fs::read(p.folder().join(p.manifest[kind]["path"].as_str().unwrap())).unwrap();
    let original=read("original");
    assert_eq!(format!("{:x}",sha2::Sha256::digest(&original)),map);
    let matte=image::load_from_memory(&read("mask")).unwrap().into_luma8();
    let annotated=image::load_from_memory(&read("marked")).unwrap().into_rgba8();
    let orig=image::load_from_memory(&original).unwrap().into_rgba8();
    assert_eq!((16,16),matte.dimensions());
    assert_eq!(matte.get_pixel(8,8).0,[255]);
    assert_eq!(matte.get_pixel(0,0).0,[0]);
    for ((alpha, before), after) in matte.pixels().zip(orig.pixels()).zip(annotated.pixels()) {
        assert_eq!(before.0[3],after.0[3]);
        if alpha.0[0]==0 { assert_eq!(before,after); }
    }
    let export=|dest:&Path|crate::production::character_texture_package::save_character_texture_map(
        &s.root,&s.id,&cid,route.revision,artifact,"OfflineTexture_head",MapRole::BaseColor,map,&points,dest
    );
    assert!(export(&s.root).is_err());
    let output=temp.path().join("delivered");
    fs::create_dir(&output).unwrap();
    let saved=export(&output).unwrap();
    assert_eq!(saved.folder().parent(),Some(output.as_path()));
    assert_eq!(saved.manifest,p.manifest);
    for kind in ["original","marked","mask"] {
        let path=p.manifest[kind]["path"].as_str().unwrap();
        assert_eq!(fs::read(saved.folder().join(path)).unwrap(),read(kind));
    }
    let durable=saved.folder().to_path_buf();drop(saved);
    assert!(durable.join("texture-repair-manifest.json").is_file());
    assert_eq!(hashes(&s.root),before);
}

#[test]
#[ignore = "requires the stock Blender and Stage14 portable Character fixture"]
fn exact_character_brush_book_reopens_and_restores_only_the_pinned_draft() {
    use crate::production::character_brush_book::{CharacterBrushBook,INDEX_FILE};
    use crate::{projects::Library,workbench::MapRequest,workbench_brush::{Mode,Pixel,Stroke}};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let scratch=tempfile::tempdir().unwrap();
    let original=scratch.path().join("source");
    clone_fixture(&seed,&original);
    let s=read_scope(&original);
    let route_folder=s.root.join("characters").join(&cid);
    let route=Route::open(&route_folder).unwrap();
    let artifact=route.character_workbench_source_id().unwrap();
    let exact=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,route.revision,artifact).unwrap();
    let (mat,i)=exact.inspection.materials.iter().enumerate().find_map(|(i,m)|
        m.bindings.iter().enumerate().find_map(|(j,b)|b.payload_sha256.is_some().then_some((i,j)))).unwrap();
    let map=MapRequest::from_inspection(&exact.inspection,mat,i).unwrap();
    let book=CharacterBrushBook::load(&s.root,&s.id,&cid,route.revision,artifact,&map).unwrap();
    assert!(book.strokes().is_empty());
    let brush=Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:4,y:5}]};
    let original_route=fs::read(route_folder.join(crate::production::INDEX)).unwrap();
    let (saved,overlay)=book.append(brush.clone(),(16,16)).unwrap();
    assert_eq!(saved.strokes(),[brush.clone()]);
    assert!(overlay.is_some());
    let frozen=fs::read(s.root.join(INDEX_FILE)).unwrap();
    assert!(book.append(brush.clone(),(16,16)).is_err(),"stale immutable draft rejected");
    assert_eq!(frozen,fs::read(s.root.join(INDEX_FILE)).unwrap());
    assert_eq!(original_route,fs::read(route_folder.join(crate::production::INDEX)).unwrap());
    let db=Library::at(scratch.path().join("library"));
    let project=projects::Project::open(&s.root).unwrap();
    let backup=db.backup(&project,None).unwrap();
    let restored=db.restore(&backup).unwrap();
    assert_eq!(frozen,fs::read(restored.root.join(INDEX_FILE)).unwrap());
    let reopened=CharacterBrushBook::load(&restored.root,&restored.info.id,&cid,route.revision,artifact,&map).unwrap();
    assert_eq!(reopened.strokes(),[brush.clone()]);
    assert!(CharacterBrushBook::load(&restored.root,&s.id,&cid,route.revision,artifact,&map).is_err());
    assert!(CharacterBrushBook::load(&restored.root,&restored.info.id,&cid,route.revision+1,artifact,&map).is_err());
    let dest=scratch.path().join("brush-output");
    fs::create_dir(&dest).unwrap();
    let publish=|book:&CharacterBrushBook|crate::production::character_texture_package::save_saved_character_texture_map(
        &s.root,&s.id,&cid,route.revision,artifact,&map.material,map.channel,&map.payload_sha256,book,&dest
    );
    assert!(publish(&book).is_err());
    assert_eq!(fs::read_dir(&dest).unwrap().count(),0);
    let package=publish(&saved).unwrap();
    assert!(package.folder().join("texture-repair-manifest.json").is_file());
    assert_eq!(package.manifest["selectedPixels"],5);
    assert_eq!(fs::read(s.root.join(INDEX_FILE)).unwrap(),frozen);
    let source=route_folder.join("production-files").join(format!("{artifact}.blend"));
    let mut bytes=fs::read(&source).unwrap();bytes[23]^=1;fs::write(&source,bytes).unwrap();
    assert!(saved.append(brush,(16,16)).is_err());
    assert_eq!(fs::read(s.root.join(INDEX_FILE)).unwrap(),frozen);
}

#[test]
#[ignore = "requires stock Blender and a saved Stage14 Character fixture with accepted Color views"]
fn prepared_character_matte_request_pins_color_and_mask_and_never_sends() {
    use crate::{workbench::{MapRole,MapStatus,MapRequest},workbench_brush::{Mode,Pixel,Stroke}};
    use crate::production::{character_brush_book::CharacterBrushBook,character_texture_package::save_character_marked_request};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let temp=tempfile::tempdir().unwrap(); let fixture=temp.path().join("project");
    clone_fixture(&seed,&fixture);
    let s=read_scope(&fixture);
    let folder=s.root.join("characters").join(&cid);
    let route=Route::open(&folder).unwrap(); let source=route.character_workbench_source_id().unwrap();
    let inspected=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,route.revision,source).unwrap();
    let (m,row)=inspected.inspection.materials.iter().enumerate().find(|(_,m)|m.name=="OfflineTexture_head").unwrap();
    let (i,_) =row.bindings.iter().enumerate().find(|(_,b)|b.channel==MapRole::BaseColor&&b.status==MapStatus::Verified).unwrap();
    let req=MapRequest::from_inspection(&inspected.inspection,m,i).unwrap();
    let book=CharacterBrushBook::load(&s.root,&s.id,&cid,route.revision,source,&req).unwrap();
    let (saved,_)=book.append(Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:7,y:7}]},(16,16)).unwrap();
    let baseline=hashes(&s.root);
    let dest=temp.path().join("deliver");fs::create_dir(&dest).unwrap();
    let run=|note:&str|save_character_marked_request(
        &s.root,&s.id,&cid,route.revision,source,&req.material,req.channel,&req.payload_sha256,&saved,note,&dest);
    assert!(run(" ").is_err());assert_eq!(fs::read_dir(&dest).unwrap().count(),0);
    let package=run("Clean just the marked paint near the border.").unwrap();
    let bytes=fs::read(package.folder().join("request.md")).unwrap();
    let text=std::str::from_utf8(&bytes).unwrap();
    assert!(text.contains("Clean just the marked paint near the border."));
    assert!(text.contains("White mask pixels") && text.contains("Nothing was authorized or sent"));
    assert!(!text.contains(s.root.to_str().unwrap()));
    assert_eq!(format!("{:x}",sha2::Sha256::digest(&bytes)),package.manifest["repairRequest"]["sha256"]);
    let copy=crate::production::prepared_character_request::PreparedCharacterRequest::register(
        &s.root,&s.id,&cid,route.revision,source,"Clean just the marked paint near the border.",
        package.folder(),&package.manifest,&saved
    ).unwrap();
    assert_eq!(copy.verified_text(&saved).unwrap().as_bytes(),bytes);
    let leaf=package.folder().join("map-01-mask.png");
    let exact_mask=fs::read(&leaf).unwrap();
    let sealed_copy=copy.verify_for_copy(&saved).unwrap();
    let mut wrong=exact_mask.clone();wrong[30]^=1;
    fs::write(&leaf,wrong).unwrap();
    assert!(sealed_copy.at_clipboard().is_err());
    assert!(copy.verified_text(&saved).is_err());
    fs::write(&leaf,exact_mask).unwrap();
    assert_eq!(copy.verified_text(&saved).unwrap().as_bytes(),bytes);
    let json_text=text.split_once("```json\n").unwrap().1.split_once("\n```").unwrap().0;
    let record:serde_json::Value=serde_json::from_str(json_text).unwrap();
    let ctx=&record["referenceContext"];
    assert_eq!(ctx["currentColorViews"].as_array().unwrap().len(),8);
    assert!(ctx["currentColorViews"].as_array().unwrap().iter().all(|r|
        r["slot"].as_str().unwrap().starts_with("reference-")));
    assert_eq!(record["repairTarget"]["selectedPixels"],5);
    assert_eq!(record["repairTarget"]["source"]["artifactId"],source);
    assert_eq!(record["repairTarget"]["startsAgent"],false);
    assert_eq!(hashes(&s.root),baseline);
    let path=s.root.join(ctx["currentColorViews"][0]["image"]["file"].as_str().unwrap());
    let mut data=fs::read(&path).unwrap();data[32]^=1;fs::write(&path,data).unwrap();
    let captured=hashes(&s.root);
    assert!(run("The old Color reference must not be rebound.").is_err());
    assert!(copy.verified_text(&saved).is_err());
    assert_eq!(fs::read_dir(&dest).unwrap().count(),1);
    assert_eq!(hashes(&s.root),captured);
}

#[test]
#[ignore = "requires stock Blender and a Character Stage14 fixture"]
fn character_annotation_wire_lists_and_reads_only_the_exact_current_saved_draft() {
    use crate::production::character_brush_book::CharacterBrushBook;
    use crate::{workbench::MapRequest,workbench_brush::{Mode,Pixel,Stroke}};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let temp=tempfile::tempdir().unwrap();let folder=temp.path().join("character");
    clone_fixture(&seed,&folder);
    let s=read_scope(&folder);
    let route_dir=s.root.join("characters").join(&cid);
    let route=Route::open(&route_dir).unwrap(); let aid=route.character_workbench_source_id().unwrap();
    let args=json!({"projectId":s.id,"characterId":cid,"artifactId":aid,"expectedRevision":route.revision});
    let tag="texture_annotation_list";
    let query=|tool,req|call(&s,tool,req,None);
    let before=hashes(&s.root);
    let empty=query(tag,args.clone());
    assert_eq!(empty["data"]["drafts"],json!([]));
    assert_eq!(empty["temporaryLocalInspection"],false);
    assert_eq!(hashes(&s.root),before);
    let proof=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,route.revision,aid).unwrap();
    let map=proof.inspection.materials.iter().enumerate().find_map(|(i,m)|m.bindings.iter().enumerate()
        .find_map(|(j,b)|if b.status==crate::workbench::MapStatus::Verified {
            MapRequest::from_inspection(&proof.inspection,i,j)
        } else {None})).unwrap();
    let book=CharacterBrushBook::load(&s.root,&s.id,&cid,route.revision,aid,&map).unwrap();
    let mark=Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:5,y:6}]};
    let (saved,_)=book.append(mark.clone(),(16,16)).unwrap();
    let clean=hashes(&s.root);
    let listing=query(tag,args.clone());
    assert_eq!(listing["data"]["pagination"]["total"],1);
    assert_eq!(listing["data"]["drafts"][0]["mapSha256"],map.payload_sha256);
    assert_eq!(listing["strokeCoordinatesIncluded"],false);
    let mut read=args.clone();read["draftSha256"]=listing["data"]["drafts"][0]["draftSha256"].clone();
    let row=query("texture_annotation_get",read.clone());
    assert_eq!(row["data"]["strokeSummaries"][0]["radius"],1);
    assert_eq!(row["data"]["strokes"][0]["points"][0],json!({"x":5,"y":6}));
    assert_eq!(row["data"]["draft"],listing["data"]["drafts"][0]);
    assert_eq!(hashes(&s.root),clean);
    let mut mixed=read.clone();mixed["assetId"]=json!("asset-Foreign");mixed["noteId"]=json!(1);
    let envelope=rpc(&s,"tools/call",json!({"name":"texture_annotation_get","arguments":mixed}));
    assert_eq!(envelope["isError"],true);
    let (latest,_)=saved.append(mark,(16,16)).unwrap();
    let changed=hashes(&s.root);
    call(&s,"texture_annotation_get",read,Some("draft changed"));
    assert_eq!(latest.strokes().len(),2);
    assert_eq!(hashes(&s.root),changed);
}

#[test]
#[ignore = "requires stock Blender and portable Character Stage14 fixture"]
fn character_annotation_prepare_stores_exact_portable_package_once_and_replays_only_current_draft() {
    use crate::{workbench::MapRequest,workbench_brush::{Mode,Pixel,Stroke},projects::Library};
    use crate::production::character_brush_book::CharacterBrushBook;
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp=tempfile::tempdir().unwrap();let path=tmp.path().join("repair-project");
    clone_fixture(&seed,&path);
    let s=read_scope(&path);
    let dir=s.root.join("characters").join(&cid);
    let original=Route::open(&dir).unwrap();let aid=original.character_workbench_source_id().unwrap();
    let source=dir.join("production-files").join(format!("{aid}.blend"));
    let source_before=fs::read(&source).unwrap();
    let proof=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,original.revision,aid).unwrap();
    let req=proof.inspection.materials.iter().enumerate().find_map(|(i,m)|
        m.bindings.iter().enumerate().find_map(|(j,b)|if b.status==crate::workbench::MapStatus::Verified {
            MapRequest::from_inspection(&proof.inspection,i,j)
        } else {None})).unwrap();
    let book=CharacterBrushBook::load(&s.root,&s.id,&cid,original.revision,aid,&req).unwrap();
    let (_,_) = book.append(Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:7,y:8}]},(16,16)).unwrap();
    let scoped=|revision|json!({"projectId":s.id,"characterId":cid,"artifactId":aid,"expectedRevision":revision});
    let assemble=|revision| {
        let mut q=scoped(revision);
        let drafts=call(&s,"texture_annotation_list",q.clone(),None);
        q["draftSha256"]=drafts["data"]["drafts"][0]["draftSha256"].clone();
        q["note"]=json!("Repair the selected marks while leaving everything else untouched.");
        q
    };
    let tool="texture_annotation_prepare_repair";
    let first=assemble(original.revision);
    let mut mixed=first.clone();mixed["destination"]=json!("/unscoped");
    let before=hashes(&s.root);
    assert_eq!(rpc(&s,"tools/call",json!({"name":tool,"arguments":mixed}))["isError"],true);
    assert_eq!(hashes(&s.root),before);
    let created=call(&s,tool,first.clone(),None);
    assert_eq!(created["replayed"],false);
    assert_eq!(created["stageAdvanced"],false);
    assert_eq!(created["sendsToProvider"],false);
    assert_eq!(created["sourceChanged"],false);
    let reopened=Route::open(&dir).unwrap();
    assert_eq!(reopened.completed,original.completed);
    assert_eq!(reopened.revision,original.revision+1);
    assert_eq!(fs::read(&source).unwrap(),source_before);
    for key in ["original","marked","mask","manifest","request"] {
        let rel=created[key]["file"].as_str().unwrap();
        let data=fs::read(s.root.join(rel)).unwrap();
        assert!(rel.starts_with(&format!("characters/{cid}/production-files/")));
        assert_eq!(format!("{:x}",sha2::Sha256::digest(&data)),created[key]["sha256"]);
    }
    assert!(fs::read_to_string(s.root.join(created["request"]["file"].as_str().unwrap())).unwrap()
        .contains("Repair the selected marks"));
    let after=hashes(&s.root);
    call(&s,tool,first,Some("revision changed"));
    assert_eq!(hashes(&s.root),after);
    let fresh=assemble(reopened.revision);
    let replay=call(&s,tool,fresh.clone(),None);
    assert_eq!(replay["replayed"],true);
    assert_eq!(replay["requestId"],created["requestId"]);
    assert_eq!(replay["request"],created["request"]);
    assert_eq!(hashes(&s.root),after);
    let library=Library::at(tmp.path().join("library"));
    let project=projects::Project::open(&s.root).unwrap();
    let backup=library.backup(&project,None).unwrap();
    let restored=library.restore(&backup).unwrap();
    for key in ["original","marked","mask","manifest","request"] {
        let rel=created[key]["file"].as_str().unwrap();
        assert_eq!(fs::read(restored.root.join(rel)).unwrap(),fs::read(s.root.join(rel)).unwrap());
    }
    let mask=s.root.join(created["mask"]["file"].as_str().unwrap());
    let mut tampered=fs::read(&mask).unwrap();tampered[20]^=1;fs::write(&mask,tampered).unwrap();
    let bad=hashes(&s.root);
    call(&s,tool,fresh,Some("request is incomplete or changed"));
    assert_eq!(hashes(&s.root),bad);
}

#[test]
#[ignore = "requires stock Blender and portable Character Stage14 fixture"]
fn character_annotation_multi_map_request_is_exact_atomic_and_portable() {
    use crate::{workbench::{MapRequest,MapStatus},workbench_brush::{Mode,Pixel,Stroke},projects::Library};
    use crate::production::character_brush_book::CharacterBrushBook;
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp=tempfile::tempdir().unwrap();let path=tmp.path().join("repair-project");
    clone_fixture(&seed,&path);
    let s=read_scope(&path);
    let dir=s.root.join("characters").join(&cid);
    let original=Route::open(&dir).unwrap();let aid=original.character_workbench_source_id().unwrap();
    let source=dir.join("production-files").join(format!("{aid}.blend"));
    let source_before=fs::read(&source).unwrap();
    let proof=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,original.revision,aid).unwrap();
    let mut maps=Vec::new();
    for (i,m) in proof.inspection.materials.iter().enumerate(){
        for (j,b) in m.bindings.iter().enumerate().filter(|(_,b)|b.status==MapStatus::Verified){
            let req=MapRequest::from_inspection(&proof.inspection,i,j).unwrap();
            assert_eq!(req.payload_sha256,b.payload_sha256.as_ref().unwrap().as_str());
            if req.width>=16 && req.height>=16 {maps.push(req);}
        }
    }
    assert!(maps.len()>=2,"the stock fixture must contain separate verified maps: {maps:?}");
    let maps=&maps[..2];
    let change=|map:&MapRequest,mode,x,y|{
        CharacterBrushBook::load(&s.root,&s.id,&cid,original.revision,aid,map).unwrap()
            .append(Stroke{mode,radius:1,points:vec![Pixel{x,y}]},(16,16)).unwrap()
    };
    change(&maps[0],Mode::Paint,4,5);
    change(&maps[1],Mode::Paint,9,10);
    change(&maps[1],Mode::Erase,9,10);
    let build=|revision|{
        let mut q=json!({"projectId":s.id,"characterId":cid,"artifactId":aid,"expectedRevision":revision});
        let read=call(&s,"texture_annotation_list",q.clone(),None);
        let drafts=read["data"]["drafts"].as_array().unwrap();
        assert_eq!(drafts.len(),2);
        q["draftSha256s"]=json!(drafts.iter().map(|d|d["draftSha256"].clone()).collect::<Vec<_>>());
        q["note"]=json!("Repair both exact marked maps and nothing else.");
        q
    };
    let tool="texture_annotation_prepare_repair";
    let broken=build(original.revision);
    let clean=hashes(&s.root);
    let result=rpc(&s,"tools/call",json!({"name":tool,"arguments":broken}));
    assert_eq!(result["isError"],true,"{result}");
    assert_eq!(hashes(&s.root),clean);
    assert_eq!(Route::open(&dir).unwrap().revision,original.revision);
    change(&maps[1],Mode::Paint,9,10);
    let native=CharacterBrushBook::load(&s.root,&s.id,&cid,original.revision,aid,&maps[0]).unwrap();
    let out_dir=tmp.path().join("chosen-folder");fs::create_dir(&out_dir).unwrap();
    let before_native=hashes(&s.root);
    assert!(native.save_batch(&[0,1],"Never publish inside the project.",&s.root).is_err());
    let exported=native.save_batch(&[0,1],"Keep the original BLEND; touch both marked areas.",&out_dir).unwrap();
    assert_eq!(exported.parent(),Some(out_dir.as_path()));
    assert_eq!(hashes(&s.root),before_native);
    assert_eq!(fs::read_dir(&exported).unwrap().count(),8);
    let saved:serde_json::Value=serde_json::from_slice(&fs::read(exported.join("texture-repair-manifest.json")).unwrap()).unwrap();
    assert_eq!(saved["format"],2);
    assert_eq!(saved["targets"].as_array().unwrap().len(),2);
    assert!(fs::read_to_string(exported.join("request.md")).unwrap().contains("Keep the original BLEND"));
    for target in saved["targets"].as_array().unwrap(){
        for key in ["original","marked","mask"]{
            let rel=target[key]["file"].as_str().unwrap();
            assert_eq!(Path::new(rel).components().count(),1);
            let value=fs::read(exported.join(rel)).unwrap();
            assert_eq!(format!("{:x}",sha2::Sha256::digest(&value)),target[key]["sha256"]);
        }
    }
    change(&maps[0],Mode::Paint,4,5);
    assert!(native.save_batch(&[0,1],"The selected marks changed.",&out_dir).is_err());
    assert_eq!(fs::read_dir(&out_dir).unwrap().count(),1);
    let first=build(original.revision);
    let mut duplicate=first.clone(); duplicate["draftSha256s"][1]=duplicate["draftSha256s"][0].clone();
    let before=hashes(&s.root);
    assert_eq!(rpc(&s,"tools/call",json!({"name":tool,"arguments":duplicate}))["isError"],true);
    assert_eq!(hashes(&s.root),before);
    let out=call(&s,tool,first.clone(),None);
    assert_eq!(out["replayed"],false);
    assert_eq!(out["stageAdvanced"],false);
    assert_eq!(out["sourceChanged"],false);
    let reopened=Route::open(&dir).unwrap();
    assert_eq!(reopened.completed,original.completed);
    assert_eq!(reopened.revision,original.revision+1);
    assert_eq!(fs::read(&source).unwrap(),source_before);
    let list=out["maps"].as_array().unwrap();
    assert_eq!(list.len(),2);
    let manifest:serde_json::Value=serde_json::from_slice(&fs::read(s.root.join(out["manifest"]["file"].as_str().unwrap())).unwrap()).unwrap();
    assert_eq!(manifest["format"],2);
    assert_eq!(manifest["targets"].as_array().unwrap().len(),2);
    let mut verified_files=Vec::new();
    for (i,row) in list.iter().enumerate(){
        let binding=&manifest["targets"][i];
        let req=maps.iter().find(|req|binding["map"]["material"]==req.material
            && binding["map"]["payloadSha256"]==req.payload_sha256
            && binding["map"]["channel"]==json!(req.channel)).unwrap();
        assert!(!binding["uvBinding"].as_array().unwrap().is_empty());
        let position=if req==&maps[0] {(4,5,9,10)} else {(9,10,4,5)};
        let mask=image::open(s.root.join(row["mask"]["file"].as_str().unwrap())).unwrap().to_luma8();
        assert_eq!(mask.get_pixel(position.0,position.1)[0],255);
        assert_eq!(mask.get_pixel(position.2,position.3)[0],0);
        assert_eq!(row["mapSha256"],row["original"]["sha256"]);
        for k in ["original","marked","mask"]{
            assert!(row[k]["name"].as_str().unwrap().starts_with(&format!("map-{:02}-",i+1)));
            verified_files.push(row[k].clone());
        }
    }
    verified_files.extend([out["request"].clone(),out["manifest"].clone()]);
    let mut reverse=build(reopened.revision);
    reverse["draftSha256s"].as_array_mut().unwrap().reverse();
    let written=hashes(&s.root);
    let replay=call(&s,tool,reverse,None);
    assert_eq!(replay["replayed"],true);
    assert_eq!(replay["maps"],out["maps"]);
    assert_eq!(replay["requestId"],out["requestId"]);
    assert_eq!(hashes(&s.root),written);
    let library=Library::at(tmp.path().join("library"));
    let restored=library.restore(&library.backup(&projects::Project::open(&s.root).unwrap(),None).unwrap()).unwrap();
    for row in verified_files {
        let rel=row["file"].as_str().unwrap();
        let bytes=fs::read(s.root.join(rel)).unwrap();
        assert_eq!(bytes,fs::read(restored.root.join(rel)).unwrap());
        assert_eq!(format!("{:x}",sha2::Sha256::digest(&bytes)),row["sha256"]);
    }
}

#[test]
#[ignore = "requires stock Blender and portable Character Stage14 fixture"]
fn masked_character_return_checks_reopened_packed_pixels_before_manual_review() {
    use crate::{production::character_brush_book::CharacterBrushBook,workbench::{MapRequest,MapStatus,MapRole},
        workbench_brush::{Mode,Pixel,Stroke}};
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp=tempfile::tempdir().unwrap();let path=tmp.path().join("masked-return");
    clone_fixture(&seed,&path);
    let s=read_scope(&path);
    let dir=s.root.join("characters").join(&cid);
    let initial=Route::open(&dir).unwrap();let aid=initial.character_workbench_source_id().unwrap();
    let source=dir.join("production-files").join(format!("{aid}.blend"));
    let baseline=fs::read(&source).unwrap();
    let proof=crate::production::inspect_character_workbench(&s.root,&s.id,&cid,initial.revision,aid).unwrap();
    let (i,m)=proof.inspection.materials.iter().enumerate().find(|(_,m)|m.name=="OfflineTexture_head").unwrap();
    let (j,_)=m.bindings.iter().enumerate().find(|(_,b)|b.channel==MapRole::BaseColor&&b.status==MapStatus::Verified).unwrap();
    let req=MapRequest::from_inspection(&proof.inspection,i,j).unwrap();
    CharacterBrushBook::load(&s.root,&s.id,&cid,initial.revision,aid,&req).unwrap()
        .append(Stroke{mode:Mode::Paint,radius:1,points:vec![Pixel{x:7,y:8}]},(16,16)).unwrap();
    let args=json!({"projectId":s.id,"characterId":cid,"artifactId":aid,"expectedRevision":initial.revision});
    let list=call(&s,"texture_annotation_list",args.clone(),None);
    let mut staged=args.clone();
    staged["draftSha256"]=list["data"]["drafts"][0]["draftSha256"].clone();
    staged["note"]=json!("Return only this saved marked area.");
    let receipt=call(&s,"texture_annotation_prepare_repair",staged,None);
    let revision=receipt["workflowRevision"].as_u64().unwrap();
    let begin="model_workbench_begin_correction";
    let mut begin_args=json!({"projectId":s.id,"id":cid,"expectedRevision":revision,
        "artifactId":aid,"expectedSourceHash":aid,"purpose":"textures",
        "note":"Keep alpha and pixels outside the selected mask.","targetObjects":["Atelier_head"],
        "maskedRequestId":receipt["requestId"]});
    let valid=begin_args["maskedRequestId"].clone();begin_args["maskedRequestId"]=json!("f".repeat(64));
    let before=hashes(&s.root);
    call(&s,begin,begin_args.clone(),Some("Select a saved masked request"));
    assert_eq!(hashes(&s.root),before);
    begin_args["maskedRequestId"]=valid;
    let op=call(&s,begin,begin_args,None);
    assert_eq!(op["maskedRequestId"],receipt["requestId"]);
    let working=s.root.join(op["workingCopy"]["relativePath"].as_str().unwrap());
    let old=fs::read(s.root.join(receipt["original"]["file"].as_str().unwrap())).unwrap();
    let pixels=working.parent().unwrap().join("verified-return-pixels.png");
    let mut too_large=image::load_from_memory(&old).unwrap().into_rgba8();
    too_large.get_pixel_mut(7,8).0[0]^=0x64;
    too_large.get_pixel_mut(0,0).0[0]^=0x64;
    too_large.save(&pixels).unwrap();
    stock_edit("pack-mask-candidate",&working,tmp.path(),0);
    let task=json!({"projectId":s.id,"id":cid,"expectedRevision":revision,"operationId":op["operationId"]});
    let submit="model_workbench_submit_correction";
    let before=hashes(&s.root);
    call(&s,submit,task.clone(),Some("outside the saved mask"));
    assert_eq!(hashes(&s.root),before);
    assert!(Route::open(&dir).unwrap().pending_character_correction().is_none());

    let mut corrected=image::load_from_memory(&old).unwrap().into_rgba8();
    corrected.get_pixel_mut(7,8).0[0]^=0x64;
    corrected.save(&pixels).unwrap();
    fs::write(&working,&baseline).unwrap();
    stock_edit("pack-mask-candidate",&working,tmp.path(),0);
    let result=call(&s,submit,task.clone(),None);
    assert_eq!(result["maskedRequestId"],receipt["requestId"]);
    assert_eq!(result["outsideMaskPixelsPreserved"],true);
    assert_eq!(result["alphaPreserved"],true);
    assert_eq!(result["reviewApproved"],false);
    let candidate=dir.join("production-files").join(format!("{}.blend",result["candidateArtifactId"].as_str().unwrap()));
    assert_eq!(stock_edit("read",&candidate,tmp.path(),0).unwrap(),fs::read(&pixels).unwrap());
    let report=dir.join("production-files").join(format!("{}.json",result["auditSha256"].as_str().unwrap()));
    let audit:serde_json::Value=serde_json::from_slice(&fs::read(report).unwrap()).unwrap();
    assert_eq!(audit["maskedReturn"]["maps"][0]["selectedPixels"],5);
    assert_eq!(audit["maskedReturn"]["maps"][0]["changedPixels"],1);
    assert_eq!(audit["maskedReturn"]["visualQualityVerified"],false);
    assert!(audit["changedMaps"][0].get("packedBytes").is_none());
    let pending=Route::open(&dir).unwrap();
    assert_eq!(pending.completed,initial.completed);
    assert_eq!(pending.character_workbench_source_id(),Some(aid));
    assert_eq!(fs::read(&source).unwrap(),baseline);
    let again=call(&s,submit,task.clone(),None);
    assert_eq!(again["candidateArtifactId"],result["candidateArtifactId"]);
    assert_eq!(again["idempotent"],true);
    let saved=fs::read(&candidate).unwrap();
    let mut damaged=saved.clone();damaged[40]^=1;fs::write(&candidate,&damaged).unwrap();
    let before=hashes(&s.root);
    let refused=rpc(&s,"tools/call",json!({"name":submit,"arguments":task.clone()}));
    assert_eq!(refused["isError"],true);
    assert_eq!(hashes(&s.root),before);
    fs::write(&candidate,saved).unwrap();
    let mask=s.root.join(receipt["mask"]["file"].as_str().unwrap());
    let mut damaged=fs::read(&mask).unwrap();damaged[30]^=1;fs::write(mask,damaged).unwrap();
    let before=hashes(&s.root);
    let refused=rpc(&s,"tools/call",json!({"name":submit,"arguments":task}));
    assert_eq!(refused["isError"],true);
    assert_eq!(hashes(&s.root),before);
}

#[test]
#[ignore = "requires stock Blender 5.3.1 and portable Character Stage14 fixture"]
fn exact_managed_blender_editor_handoff_keeps_source_and_refuses_replaced_copy() {
    let seed=PathBuf::from(std::env::var_os("AETHERFLOW_STAGE14_FIXTURE").unwrap());
    let cid=std::env::var("AETHERFLOW_STAGE14_CARD").unwrap();
    let tmp=tempfile::tempdir().unwrap();
    let profile=tmp.path().join("managed-editor");
    clone_fixture(&seed,&profile);
    let s=read_scope(&profile);
    let dir=s.root.join("characters").join(&cid);
    let route=Route::open(&dir).unwrap();
    let aid=route.character_workbench_source_id().unwrap();
    let prepared=call(&s,"model_workbench_begin_correction",json!({"projectId":s.id,"id":cid,"expectedRevision":route.revision,
        "artifactId":aid,"expectedSourceHash":aid,"purpose":"textures","note":"Exact managed editor fixture.","targetObjects":["Atelier_head"]}),None);
    let key=crate::production::ManagedEditorKey{project_id:s.id.clone(),character_id:cid.clone(),revision:route.revision,
        source:aid.into(),operation:prepared["operationId"].as_str().unwrap().into()};
    let work=s.root.join(prepared["workingCopy"]["relativePath"].as_str().unwrap());
    let approved=dir.join("production-files").join(format!("{aid}.blend"));
    let baseline=fs::read(&approved).unwrap();
    assert_eq!(crate::production::managed_working_sha(&s.root,&key).unwrap(),aid);
    let check=crate::production::ManagedEditor::check(&s.root,&key,aid).unwrap();
    let cmd=check.test_handoff().unwrap();
    assert_eq!(cmd.directory,work.parent().unwrap());
    assert_eq!(cmd.args.iter().last().unwrap(),work.as_os_str());
    assert_eq!(cmd.args.iter().map(|v|v.to_string_lossy()).collect::<Vec<_>>()[..3],
        ["--disable-autoexec","--threads","1"]);
    assert_eq!(cmd.executable,PathBuf::from(std::env::var_os("AETHERFLOW_BLENDER").unwrap()));
    let checked=crate::production::ManagedEditor::check(&s.root,&key,aid).unwrap();
    let mut different=baseline.clone();different[20]^=1;
    fs::write(&work,&different).unwrap();
    assert!(checked.test_handoff().is_err());
    assert!(crate::production::ManagedEditor::check(&s.root,&key,aid).is_err());
    let actual=crate::production::managed_working_sha(&s.root,&key).unwrap();
    assert_ne!(actual,aid);
    assert_eq!(fs::read(&approved).unwrap(),baseline);
    assert_eq!(Route::open(&dir).unwrap().revision,route.revision);
    let wrong=crate::production::ManagedEditorKey{operation:"c".repeat(64),..key};
    assert!(crate::production::managed_working_sha(&s.root,&wrong).is_err());
}
