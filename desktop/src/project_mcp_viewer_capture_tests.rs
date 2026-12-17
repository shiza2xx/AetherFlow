use super::*;
use crate::{
    assets_catalog::tests::triangle,
    glb, raster,
    viewer_capture::{self, Owner, Source},
    workspace::Review,
};
use base64::Engine as _;
use glam::{Vec2, Vec3};
use std::{collections::BTreeMap, fs};

const BGRA: [u8; 16] = [
    10, 50, 200, 255, 210, 14, 11, 255, 26, 155, 9, 255, 80, 74, 61, 255,
];

struct Fixture {
    _temp: tempfile::TempDir,
    library: projects::Library,
    project: projects::Project,
    source: Source,
    model: glb::Scene,
    other: String,
}

fn fixture() -> Fixture {
    let temp = tempfile::tempdir().unwrap();
    let library = projects::Library::at(temp.path().join("library"));
    let project = library.create("Same project title").unwrap();
    let cat = characters::Catalog::open(&project.root)
        .unwrap()
        .create(&project.root, "Same character title")
        .unwrap()
        .create(&project.root, "Same character title")
        .unwrap();
    let a = &cat.entries[0];
    let b = &cat.entries[1];
    let glb = triangle(1.);
    let (review, slot) = Review::default()
        .stage(&a.path(&project.root), "same.glb", &glb)
        .unwrap();
    Review::default()
        .stage(&b.path(&project.root), "same.glb", &glb)
        .unwrap();
    let source = Source {
        owner: Owner {
            root: project.root.clone(),
            project: project.info.id.clone(),
            card: a.id.clone(),
        },
        slot,
        revision: review.current.unwrap(),
    };
    let model = glb::parse_staged_bytes("same.glb".into(), glb).unwrap();
    Fixture {
        _temp: temp,
        library,
        project,
        source,
        model,
        other: b.id.clone(),
    }
}

impl Fixture {
    fn save(&self, pixels: [u8; 16]) {
        let view = raster::View {
            look: raster::Look::Material,
            yaw: 0.2,
            pitch: -0.3,
            zoom: 1.,
            pan: Vec2::ZERO,
            frame: Some((Vec3::ZERO, Vec3::ONE)),
        };
        self.source
            .clone()
            .seal()
            .unwrap()
            .prepare(&self.model, &pixels, (2, 2), view)
            .unwrap()
            .publish()
            .unwrap();
    }

    fn files(&self, metadata: &J) -> PathBuf {
        self.project
            .root
            .join("characters")
            .join(&self.source.owner.card)
            .join(format!(
                "viewer-capture-{}",
                metadata["captureId"].as_str().unwrap(),
            ))
    }

    fn latest(&self) -> J {
        latest_args(&self.project, &self.source.owner.card)
    }
}

fn latest_args(project: &projects::Project, card: &str) -> J {
    json!({"mode":"latest","projectId":project.info.id,"characterId":card})
}

fn read_args(metadata: &J) -> J {
    json!({"mode":"read","projectId":metadata["projectId"],"characterId":metadata["characterId"],
           "captureId":metadata["captureId"],"expectedPngSha256":metadata["pngSha256"]})
}

fn wire(project: &projects::Project, protocol: &str, arguments: J) -> J {
    wire_named(project, protocol, VIEWER_CAPTURE_READ, arguments)
}

fn wire_named(project: &projects::Project, protocol: &str, name: &str, arguments: J) -> J {
    let mut input = Vec::new();
    for msg in [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":protocol}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
               "params":{"name":name,"arguments":arguments}}),
    ] {
        send(&mut input, &msg).unwrap();
    }
    let mut output = Vec::new();
    run(
        Scope {
            root: project.root.clone(),
            id: project.info.id.clone(),
        },
        input.as_slice(),
        &mut output,
    )
    .unwrap();
    let text = std::str::from_utf8(&output).unwrap();
    let replies: Vec<J> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["result"]["protocolVersion"], protocol);
    assert_eq!(replies[1]["id"], 2);
    replies.into_iter().last().unwrap()["result"].clone()
}

#[path = "project_mcp_viewer_capture_request_tests.rs"]
mod request_tests;

fn tool(project: &projects::Project, args: J) -> J {
    wire(project, PROTOCOLS[0], args)
}

fn data(reply: &J) -> J {
    assert_eq!(reply["isError"], false, "{reply}");
    assert_eq!(reply["content"][0]["type"], "text");
    let text: J = serde_json::from_str(reply["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["ok"], true);
    text["data"].clone()
}

fn text_only(reply: &J) -> J {
    assert_eq!(reply["content"].as_array().unwrap().len(), 1);
    data(reply)
}

fn png(reply: &J) -> Vec<u8> {
    assert_eq!(reply["content"].as_array().unwrap().len(), 2);
    let block = &reply["content"][1];
    assert_eq!(block.as_object().unwrap().len(), 3);
    assert_eq!(block["type"], "image");
    assert_eq!(block["mimeType"], "image/png");
    base64::engine::general_purpose::STANDARD
        .decode(block["data"].as_str().unwrap())
        .unwrap()
}

fn fail(reply: &J) -> String {
    assert_eq!(reply["isError"], true, "{reply}");
    let content = reply["content"].as_array().unwrap();
    assert_eq!(content.len(), 1);
    assert_eq!(content[0]["type"], "text");
    let text: J = serde_json::from_str(content[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(text["ok"], false);
    text["error"]["message"].as_str().unwrap().into()
}

fn tree(path: &Path) -> BTreeMap<PathBuf, String> {
    fn walk(root: &Path, folder: &Path, out: &mut BTreeMap<PathBuf, String>) {
        for entry in fs::read_dir(folder).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let key = path.strip_prefix(root).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                out.insert(key, "directory".into());
                walk(root, &path, out);
            } else {
                out.insert(
                    key,
                    format!("{:x}", Sha256::digest(fs::read(path).unwrap())),
                );
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(path, path, &mut out);
    out
}

#[test]
fn newest_metadata_and_exact_standard_image_are_bounded_unchanged_and_portable() {
    let f = fixture();
    f.save(BGRA);
    let earlier = text_only(&tool(&f.project, f.latest()));
    let mut other_pixels = BGRA;
    other_pixels[0] ^= 127;
    f.save(other_pixels);
    let before = tree(&f.project.root);
    let newest = text_only(&tool(&f.project, f.latest()));
    assert_eq!(newest.as_object().unwrap().len(), 11);
    assert_eq!(newest["origin"].as_object().unwrap().len(), 3);
    assert_eq!(newest["scope"], "savedCharacterViewportCapture");
    assert_eq!(newest["ordinal"], 2);
    assert_eq!(newest["projectId"], f.project.info.id);
    assert_eq!(newest["characterId"], f.source.owner.card);
    assert_eq!(newest["width"], 2);
    assert_eq!(newest["height"], 2);
    assert_eq!(newest["origin"]["slot"], "current");
    assert_eq!(newest["origin"]["revisionSha256"], f.source.revision.id());
    assert_eq!(newest["origin"]["projectId"], f.project.info.id);
    assert_ne!(newest["captureId"], earlier["captureId"]);
    assert_ne!(newest["pngSha256"], earlier["pngSha256"]);
    assert!(
        !newest
            .to_string()
            .contains(f.project.root.to_str().unwrap())
    );
    for protocol in PROTOCOLS {
        let reply = wire(&f.project, protocol, read_args(&newest));
        assert_eq!(data(&reply), newest);
        let exact = fs::read(f.files(&newest).join("frame.png")).unwrap();
        assert_eq!(png(&reply), exact);
        assert_eq!(newest["pngBytes"], exact.len());
        assert_eq!(newest["pngSha256"], format!("{:x}", Sha256::digest(exact)));
    }
    let first = tool(&f.project, read_args(&earlier));
    assert_eq!(data(&first), earlier);
    assert_eq!(
        png(&first),
        fs::read(f.files(&earlier).join("frame.png")).unwrap()
    );
    assert_eq!(tree(&f.project.root), before);

    let archive = f.library.backup(&f.project, None).unwrap();
    let portable = f.library.restore(&archive).unwrap();
    let before_clone = tree(&portable.root);
    let cloned = text_only(&tool(
        &portable,
        latest_args(&portable, &f.source.owner.card),
    ));
    assert_ne!(cloned["projectId"], newest["projectId"]);
    assert_eq!(cloned["captureId"], newest["captureId"]);
    assert_eq!(cloned["origin"], newest["origin"]);
    assert_eq!(
        png(&tool(&portable, read_args(&cloned))),
        png(&tool(&f.project, read_args(&newest)))
    );
    fail(&tool(&portable, read_args(&newest)));
    assert_eq!(tree(&portable.root), before_clone);
}

#[test]
fn exact_owner_input_and_history_never_fall_back_or_mislabel_the_live_revision() {
    let f = fixture();
    f.save(BGRA);
    let first = text_only(&tool(&f.project, f.latest()));
    f.save(BGRA);
    let later = text_only(&tool(&f.project, f.latest()));
    assert_ne!(first["captureId"], later["captureId"]);
    assert_eq!(first["pngSha256"], later["pngSha256"]);
    // Change the live Current legitimately; saved roles and source SHAs remain history.
    let character = f.files(&first).parent().unwrap().to_owned();
    let review = Review::open(&character).unwrap();
    let (candidate, _) = review.stage(&character, "new.glb", &triangle(1.5)).unwrap();
    let live = candidate.accept(&character).unwrap();
    assert_ne!(live.current.unwrap().id(), f.source.revision.id());

    let before = tree(&f.project.root);
    assert_eq!(data(&tool(&f.project, read_args(&first))), first);
    let mut foreign = read_args(&later);
    foreign["characterId"] = json!(f.other);
    fail(&tool(&f.project, foreign));
    fail(&tool(&f.project, latest_args(&f.project, &f.other)));
    for (key, invalid) in [
        ("expectedPngSha256", json!("0".repeat(64))),
        (
            "expectedPngSha256",
            json!(format!("A{}", &later["pngSha256"].as_str().unwrap()[1..])),
        ),
        ("expectedPngSha256", J::Null),
        ("captureId", json!("00000000-0000-4000-B000-000000000000")),
        ("captureId", json!("00000000-0000-0000-0000-000000000000")),
        ("captureId", json!("../frame.png")),
        ("mode", json!("open")),
        ("path", json!("/outside/frame.png")),
    ] {
        let mut input = read_args(&later);
        input[key] = invalid;
        let message = fail(&tool(&f.project, input));
        assert!(!message.contains("/outside/"));
    }
    let mut latest_mixed = f.latest();
    latest_mixed["captureId"] = J::Null;
    fail(&tool(&f.project, latest_mixed));
    let mut read_missing = read_args(&later);
    read_missing.as_object_mut().unwrap().remove("captureId");
    fail(&tool(&f.project, read_missing));
    assert_eq!(tree(&f.project.root), before);

    let folder = f.files(&later);
    fs::write(folder.join("frame.png"), b"changed bytes").unwrap();
    fail(&tool(&f.project, f.latest()));
    fail(&tool(&f.project, read_args(&later)));
    assert_eq!(data(&tool(&f.project, read_args(&first))), first);
    fs::write(folder.join("capture.json"), b"{bad receipt").unwrap();
    fail(&tool(&f.project, f.latest()));
    fail(&tool(&f.project, read_args(&later)));
    assert_eq!(data(&tool(&f.project, read_args(&first))), first);
}

#[test]
fn png_type_budget_and_verified_members_are_rechecked_before_reply() {
    let f = fixture();
    f.save(BGRA);
    let latest = text_only(&tool(&f.project, f.latest()));
    let dir = f.files(&latest);
    let file = dir.join("frame.png");
    let receipt = dir.join("capture.json");
    let proof = viewer_capture::verify_for_mcp(
        f.source.owner.clone(),
        Some((
            latest["captureId"].as_str().unwrap(),
            latest["pngSha256"].as_str().unwrap(),
        )),
    )
    .unwrap();
    let original = fs::read(&file).unwrap();
    // Replace the PNG with equal bytes after an actual checked read; no reply
    // from that proof, even though a new explicit request could verify it again.
    fs::rename(&file, f.project.root.join("moved-fixture-png")).unwrap();
    fs::write(&file, &original).unwrap();
    assert!(proof.recheck().is_err());
    assert_eq!(png(&tool(&f.project, read_args(&latest))), original);

    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
        .encode(&[1; 12], 2, 2, image::ExtendedColorType::Rgb8)
        .unwrap();
    let saved_receipt = fs::read(&receipt).unwrap();
    let mut changed: J = serde_json::from_slice(&saved_receipt).unwrap();
    changed["png_sha256"] = json!(format!("{:x}", Sha256::digest(&jpeg)));
    changed["png_bytes"] = json!(jpeg.len());
    fs::write(&receipt, serde_json::to_vec(&changed).unwrap()).unwrap();
    fs::write(&file, jpeg).unwrap();
    let mut expected = read_args(&latest);
    expected["expectedPngSha256"] = changed["png_sha256"].clone();
    fail(&tool(&f.project, expected));
    fail(&tool(&f.project, f.latest()));

    let mut changed: J = serde_json::from_slice(&saved_receipt).unwrap();
    let size = 12 * 1024 * 1024 + 1u64;
    changed["png_bytes"] = json!(size);
    fs::write(&receipt, serde_json::to_vec(&changed).unwrap()).unwrap();
    fs::File::create(&file).unwrap().set_len(size).unwrap();
    assert!(fail(&tool(&f.project, read_args(&latest))).contains("12 MiB"));
    assert!(fail(&tool(&f.project, f.latest())).contains("12 MiB"));
    // A falsely small receipt does not bypass the opened member's size cap.
    fs::write(receipt, saved_receipt).unwrap();
    fail(&tool(&f.project, read_args(&latest)));
    fail(&tool(&f.project, f.latest()));
}
