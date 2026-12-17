use super::*;
use crate::gallery::Gallery;

#[test]
fn managed_gallery_source_add_native_stdio_schema_and_exact_scope() {
    let home = tempfile::tempdir().unwrap();
    let library = projects::Library::at(home.path().join("library"));
    let project = library.create("Native source proof").unwrap();
    let catalog = characters::Catalog::open(&project.root)
        .unwrap()
        .create(&project.root, "Exact existing card")
        .unwrap();
    let card = catalog.selected().unwrap();
    let path = home.path().join("source.png");
    image::RgbImage::from_pixel(11, 18, image::Rgb([83, 50, 120]))
        .save(&path)
        .unwrap();
    let (gallery, id) = Gallery::open(&project.root)
        .unwrap()
        .import(&project.root, None, &[path], Some("Project source"), None)
        .unwrap();
    let concept = gallery.get(&id).unwrap();
    let image_sha = &concept.images[0].sha256;
    let scope = Scope {
        root: project.root.clone(),
        id: project.info.id.clone(),
    };
    let summary = scope
        .call(
            "guided_workflow_get",
            json!({"id":card.id}).as_object().unwrap(),
        )
        .unwrap();
    let source = &summary["sourceAttachment"];
    assert_eq!(source["tool"], "guided_source_add");
    assert_eq!(source["galleryLookup"], "reference_list");
    let mut good = source["commonArguments"].clone();
    assert_eq!(good["expectedSourceSha256s"], json!([]));
    good["conceptId"] = json!(id);
    good["conceptRevision"] = json!(concept.revision);
    good["imageSha256"] = json!(image_sha);
    let mut extra = good.clone();
    extra["path"] = json!("outside.png");
    let requests = [
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"guided_source_add","arguments":extra}}),
        json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"guided_source_add","arguments":good}}),
        json!({"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"guided_source_add","arguments":good}}),
        json!({"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"guided_next_actions_get","arguments":{"id":card.id}}}),
    ];
    let input = requests
        .iter()
        .map(|value| value.to_string())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    let mut out = Vec::new();
    run(scope, input.as_bytes(), &mut out).unwrap();
    let replies = std::str::from_utf8(&out)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<J>(line).unwrap())
        .collect::<Vec<_>>();
    let tools = replies[1]["result"]["tools"].as_array().unwrap();
    let tool = tools
        .iter()
        .find(|tool| tool["name"] == "guided_source_add")
        .unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(tool["inputSchema"]["required"].as_array().unwrap().len(), 7);
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(replies[2]["result"]["isError"], true);
    assert_eq!(replies[3]["result"]["isError"], false);
    assert_eq!(replies[4]["result"]["isError"], true);
    let parse = |i: usize| {
        serde_json::from_str::<J>(replies[i]["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    let attached = parse(3);
    assert_eq!(attached["data"]["sourceSha256s"], json!([image_sha]));
    assert_eq!(attached["data"]["completed"], 0);
    assert!(
        !attached
            .to_string()
            .contains(&*project.root.to_string_lossy())
    );
    let next = parse(5);
    assert_eq!(next["ok"], true);
    assert!(next["data"].get("sourceAttachment").is_none());
}
