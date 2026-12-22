//! The native project endpoint is separate from the per-model review endpoint.
//! It is explicitly bound to one managed project and advertises only live handlers.
use crate::{assets_catalog, characters, plan, projects};
use serde::Serialize;
use serde_json::{Map, Value as J, json};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

type R<T> = Result<T, String>;
const MAX_REQUEST: u64 = 512 * 1024;
// Only the exact native Partition tool may use this envelope. The 200,000
// explicitly assigned face indices of the legacy contract cannot fit 512 KiB.
const MAX_PARTITION_REQUEST: u64 = 4 * 1024 * 1024;
const PROTOCOLS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];
const VIEWER_CAPTURE_READ: &str = "viewer_capture_read";
const VIEWER_CAPTURE_REQUEST: &str = "viewer_capture_request";

#[derive(Clone)]
struct Scope {
    root: PathBuf,
    id: String,
}

struct Tool {
    name: &'static str,
    description: &'static str,
    read_only: bool,
    schema: J,
}

fn appearance_view_history_schema(restore: bool) -> J {
    let mut props=json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
        "expectedRevision":{"type":"integer","minimum":0},"expectedSourceSha256s":{"type":"array","minItems":1,
            "maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
        "slot":{"type":"string","pattern":"^(reference|depth)-(head|body)-(front|back|left|right)$"}});
    let mut required=vec!["projectId","characterId","expectedRevision","expectedSourceSha256s","slot"];
    if restore {
        props["version"]=json!({"type":"integer","minimum":0,"maximum":7});
        props["expectedSha256"]=json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        props["expectedColorVersion"]=json!({"type":"integer","minimum":0,"maximum":7});
        props["expectedColorSha256"]=json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        required.extend(["version","expectedSha256"]);
    }
    schema(props,&required)
}

fn texture_reference_history_schema(restore: bool) -> J {
    let mut props = json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
        "expectedRevision":{"type":"integer","minimum":0},"expectedSourceSha256s":{"type":"array","minItems":1,
            "maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
        "groupId":{"type":"string","minLength":1,"maxLength":128},
        "slot":{"type":"string","pattern":"^texture-reference-[0-9]{1,2}-(front|back)$"}});
    let mut required = vec!["projectId","characterId","expectedRevision","expectedSourceSha256s","groupId","slot"];
    if restore {
        props["version"] = json!({"type":"integer","minimum":0,"maximum":7});
        props["expectedSha256"] = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        props["expectedLineageHash"] = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        required.extend(["version","expectedSha256","expectedLineageHash"]);
    }
    schema(props,&required)
}

fn schema(properties: J, required: &[&str]) -> J {
    json!({"type":"object","properties":properties,"required":required,"additionalProperties":false})
}

fn scoped_artifact_read_schema(verify:bool)->J{
    let mut properties=json!({
        "projectId":{"type":"string"},"id":{"type":"string"},
        "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
        "mode":{"enum":["character-stage"]},
        "expectedRevision":{"type":"integer","minimum":0},
        "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
            "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
        "stageSlot":{"type":"string","maxLength":80},
        "version":{"type":"integer","minimum":0,"maximum":127},
    });
    if verify {
        properties["slot"]=json!({"enum":["current","candidate","previous","archived"]});
        properties["verifyOriginalSource"]=json!({"type":"boolean","description":"For native Asset versions only, also verify the exact managed glTF baseline or supported FBX, OBJ or ZIP version source."});
    } else {
        properties["query"]=json!({"type":"string","maxLength":100});
        properties["limit"]=json!({"type":"integer","minimum":1,"maximum":100});
        properties["offset"]=json!({"type":"integer","minimum":0,"maximum":512});
    }
    let mut shape=schema(properties,&["projectId","id","artifactId"]);
    let mut asset=json!({"not":{"anyOf":[{"required":["mode"]},{"required":["expectedRevision"]},
        {"required":["expectedSourceSha256s"]},{"required":["stageSlot"]},{"required":["version"]}]}});
    if verify {asset["required"]=json!(["slot"]);}
    let mut character=json!({"required":["mode","expectedRevision","expectedSourceSha256s","stageSlot","version"]});
    character["not"]=if verify {json!({"anyOf":[{"required":["slot"]},{"required":["verifyOriginalSource"]}]})}
        else {json!({"anyOf":[{"required":["query"]},{"required":["limit"]},{"required":["offset"]}]})};
    shape["oneOf"]=json!([asset,character]);
    shape
}

fn annotation_read_schema(get:bool)->J {
    let mut properties=json!({
        "projectId":{"type":"string"},"assetId":{"type":"string"},
        "slot":{"enum":["current","candidate"]},
        "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
        "characterId":{"type":"string","maxLength":96},
        "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
        "expectedRevision":{"type":"integer","minimum":0}
    });
    let mut asset=vec!["assetId","slot","expectedSha256"];
    let mut character=vec!["characterId","artifactId","expectedRevision"];
    if get {
        properties["noteId"]=json!({"type":"integer","minimum":1,"maximum":9007199254740991u64});
        properties["draftSha256"]=json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        properties["strokeOffset"]=json!({"type":"integer","minimum":0,"maximum":128});
        properties["strokeLimit"]=json!({"type":"integer","minimum":1,"maximum":8});
        asset.push("noteId");character.push("draftSha256");
    } else {
        properties["offset"]=json!({"type":"integer","minimum":0,"maximum":512});
        properties["limit"]=json!({"type":"integer","minimum":1,"maximum":64});
    }
    let excluded=|set:&[&str]|json!({"anyOf":set.iter().map(|k|json!({"required":[k]})).collect::<Vec<_>>()});
    let mut t=schema(properties,&["projectId"]);
    let mut not_asset=character.clone();
    if get {not_asset.extend(["strokeOffset","strokeLimit"]);}
    t["oneOf"]=json!([{"required":asset,"not":excluded(&not_asset)},
                      {"required":character,"not":excluded(&asset)}]);
    t
}

fn annotation_prepare_schema()->J {
    let asset=["assetId","slot","expectedSha256","noteId","expectedNoteSha256"];
    let character=["characterId","artifactId","expectedRevision","draftSha256","draftSha256s","note"];
    let excluded=|set:&[&str]|json!({"anyOf":set.iter().map(|k|json!({"required":[k]})).collect::<Vec<_>>()});
    let mut shape=schema(json!({
       "projectId":{"type":"string"},"assetId":{"type":"string"},
       "slot":{"enum":["current","candidate"]},"expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
       "noteId":{"type":"integer","minimum":1,"maximum":9007199254740991u64},
       "expectedNoteSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
       "characterId":{"type":"string","maxLength":96},"artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
       "expectedRevision":{"type":"integer","minimum":0},"draftSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
       "draftSha256s":{"type":"array","minItems":2,"maxItems":8,"uniqueItems":true,
           "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
       "note":{"type":"string","minLength":1,"maxLength":4000}
    }),&["projectId"]);
    shape["oneOf"]=json!([{"required":asset,"not":excluded(&character)},
        {"required":["characterId","artifactId","expectedRevision","note","draftSha256"],
         "not":excluded(&[asset.as_slice(),&["draftSha256s"]].concat())},
        {"required":["characterId","artifactId","expectedRevision","note","draftSha256s"],
         "not":excluded(&[asset.as_slice(),&["draftSha256"]].concat())}]);
    shape
}

fn material_preview_request_schema() -> J {
    schema(json!({"source":{"type":"object","additionalProperties":false,
                "required":["projectId","assetJobId","assetItemId","expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"],
                "properties":{"projectId":{"type":"string","maxLength":96},"assetJobId":{"type":"string","maxLength":160},
                    "assetItemId":{"type":"string","format":"uuid"},"expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","format":"uuid"},"expectedCandidateId":{"type":"string","format":"uuid"},
                    "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}}},
                "expectedPreviewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["source","expectedPreviewSha256"])
}

fn asset_workbench_preview_status_schema() -> J {
    let mut material = material_preview_request_schema();
    let mut module = schema(json!({"projectId":{"type":"string"},"assetJobId":{"type":"string","maxLength":160},
        "assetItemId":{"type":"string","format":"uuid"},"expectedRevision":{"type":"integer","minimum":0},
        "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
        &["projectId","assetJobId","assetItemId","expectedRevision","artifactId"]);
    let mut properties = module["properties"].as_object_mut().expect("module schema properties").clone();
    properties.extend(material["properties"].as_object_mut().expect("material schema properties").clone());
    let mut shape = schema(J::Object(properties), &[]);
    shape["oneOf"] = json!([
        {"required":module["required"],"not":{"anyOf":[{"required":["source"]},{"required":["expectedPreviewSha256"]}]}},
        {"required":material["required"],"not":{"anyOf":[{"required":["projectId"]},{"required":["assetJobId"]},
            {"required":["assetItemId"]},{"required":["expectedRevision"]},{"required":["artifactId"]}]}}
    ]);
    shape
}

fn plan_start_schema() -> J {
    let mut result = schema(
        json!({"projectId":{"type":"string"},"id":{"type":"string"},"kind":{"enum":["plan"]},
            "intent":{"enum":["character","asset"]},"mode":{"enum":["resume","create"]},"taskId":{"type":"string"},
            "assetJobId":{"type":"string"},
            "name":{"type":"string","minLength":1,"maxLength":240},
            "assetMode":{"enum":["composite","prop-set"]},"target":{"type":"string","minLength":1,"maxLength":4000},
            "characterId":{"type":"string"},"conceptId":{"type":"string"},
            "imageSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
            "conceptRevision":{"type":"integer","minimum":1},"expectedRevision":{"type":"integer","minimum":0}}),
        &[
            "projectId",
            "id",
            "kind",
            "intent",
            "mode",
            "taskId",
            "expectedRevision",
        ],
    );
    result["oneOf"] = json!([
        {"properties":{"intent":{"const":"character"},"mode":{"const":"resume"}},
            "required":["characterId","conceptId","imageSha256","conceptRevision"],
            "not":{"anyOf":[{"required":["assetJobId"]},{"required":["name"]},{"required":["assetMode"]},{"required":["target"]}]}},
        {"properties":{"intent":{"const":"character"},"mode":{"const":"create"},"name":{"maxLength":64}},
            "required":["name","conceptId","imageSha256","conceptRevision"],
            "not":{"anyOf":[{"required":["characterId"]},{"required":["assetJobId"]},{"required":["assetMode"]},{"required":["target"]}]}},
        {"properties":{"intent":{"const":"asset"},"mode":{"const":"resume"}},"required":["assetJobId"],
            "not":{"anyOf":[{"required":["characterId"]},{"required":["conceptId"]},
                {"required":["imageSha256"]},{"required":["conceptRevision"]},{"required":["name"]},
                {"required":["assetMode"]},{"required":["target"]}]}},
        {"properties":{"intent":{"const":"asset"},"mode":{"const":"create"}},
            "required":["name","assetMode","target","conceptId","imageSha256","conceptRevision"],
            "not":{"anyOf":[{"required":["characterId"]},{"required":["assetJobId"]}]}}
    ]);
    result
}

fn viewer_capture_read_schema() -> J {
    let mut result = schema(
        json!({
            "projectId":{"type":"string"},
            "characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
            "mode":{"enum":["latest","read"]},
            "captureId":{"type":"string","format":"uuid",
                "pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"},
            "expectedPngSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
        }),
        &["projectId", "characterId", "mode"],
    );
    result["oneOf"] = json!([
        {"properties":{"mode":{"const":"latest"}},
         "not":{"anyOf":[{"required":["captureId"]},{"required":["expectedPngSha256"]}]}},
        {"properties":{"mode":{"const":"read"}},"required":["captureId","expectedPngSha256"]},
    ]);
    result
}

fn viewer_capture_request_schema() -> J {
    let mut result = schema(
        json!({
            "projectId":{"type":"string"},
            "characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
            "mode":{"enum":["offer","submit","status"]},
            "offerId":{"type":"string","format":"uuid",
                "pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"},
            "requestId":{"type":"string","format":"uuid",
                "pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$"},
            "slot":{"enum":["current","candidate","previous"]},
            "expectedRevisionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
        }),
        &["projectId", "characterId", "mode"],
    );
    result["oneOf"] = json!([
        {"properties":{"mode":{"const":"offer"}},"not":{"anyOf":[
            {"required":["offerId"]},{"required":["requestId"]},
            {"required":["slot"]},{"required":["expectedRevisionSha256"]},
        ]}},
        {"properties":{"mode":{"enum":["submit","status"]}},
         "required":["offerId","requestId","slot","expectedRevisionSha256"]},
    ]);
    result
}

fn manual_prompt_target_schema() -> J {
    use crate::asset_studio_jobs::catalog::image_roles::prompt_batch::ROLES;
    let mut target = schema(json!({
        "itemId":{"type":"string","format":"uuid"},"role":{"enum":ROLES},
        "mode":{"const":"batch"},
    }), &["itemId","role"]);
    target["oneOf"] = json!([
        {"not":{"required":["mode"]},"properties":{"role":{"const":"image:front"}}},
        {"required":["mode"]},
    ]);
    target
}

fn manual_prompt_save_schema() -> J {
    use crate::asset_studio_jobs::catalog::image_roles::prompt_batch::{MAX_ROWS, ROLES};
    let mut request = schema(json!({
        "projectId":{"type":"string"},"id":{"type":"string"},"mode":{"const":"batch"},
        "expectedJobRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
        "expectedWorkflowRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
        "outputs":{"type":"array","minItems":1,"maxItems":MAX_ROWS,"items":schema(json!({
            "itemId":{"type":"string","format":"uuid"},"role":{"enum":ROLES},
            "lineageHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},
            "prompt":{"type":"string","maxLength":20000},
        }),&["itemId","role","lineageHash","prompt"])}
    }),&["projectId","id","expectedJobRevision","expectedWorkflowRevision","outputs"]);
    request["oneOf"] = json!([
        {"not":{"required":["mode"]},"properties":{
            "outputs":{"maxItems":1,"items":{"properties":{"role":{"const":"image:front"}}}}
        }},
        {"required":["mode"]},
    ]);
    request
}

fn surface_schema() -> J {
    use crate::production::{MAX_PARTITION_ROW_FACES, MAX_PARTITION_ROWS};
    let mut result = schema(
        json!({
            "projectId":{"type":"string"},"id":{"type":"string"},
            "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
            "mode":{"type":"string","enum":["inventory","inspect","partition","assemble","foliage","sheet","crop","normalize","guide"]},
            "itemId":{"type":"string","format":"uuid"},
            "size":{"type":"integer","const":2048},
            "width":{"type":"integer","minimum":128,"maximum":4096},
            "height":{"type":"integer","minimum":128,"maximum":4096},
            "padding":{"type":"integer","minimum":0,"maximum":2047},
            "views":{"type":"array","minItems":1,"maxItems":6,"items":{
                "type":"object","additionalProperties":false,
                "required":["role","sourceArtifactId","expectedSourceSha256","bounds"],
                "properties":{
                    "role":{"enum":["image:front","image:side","foliage:front","foliage:back","foliage:side","foliage:top"]},
                    "sourceArtifactId":{"type":"string","format":"uuid"},
                    "expectedSourceSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "bounds":{"type":"object","additionalProperties":false,"required":["x","y","width","height"],
                        "properties":{"x":{"type":"integer","minimum":0,"maximum":8191},
                                      "y":{"type":"integer","minimum":0,"maximum":8191},
                                      "width":{"type":"integer","minimum":1,"maximum":8192},
                                      "height":{"type":"integer","minimum":1,"maximum":8192}}},
                    "landmarks":{"type":"object","maxProperties":32,
                        "propertyNames":{"pattern":"^[A-Za-z0-9_-]{1,48}$"},
                        "additionalProperties":{"type":"array","minItems":2,"maxItems":2,
                                                "items":{"type":"number","minimum":0,"maximum":8191.999999999}}}
                }
            }},
            "sourceArtifactId":{"oneOf":[{"type":"string","format":"uuid"},{"type":"string","pattern":"^[a-f0-9]{64}$"}]},
            "sourceKind":{"const":"job-original"},
            "expectedSourceSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
            "role":{"enum":["image:front","image:side","foliage:front","foliage:back","foliage:side","foliage:top"]},
            "sourceRole":{"enum":["image:front","image:side","foliage:front","foliage:back","foliage:side","foliage:top"]},
            "rect":{"type":"object","additionalProperties":false,"required":["x","y","width","height"],
                "properties":{"x":{"type":"integer","minimum":0,"maximum":8191},
                              "y":{"type":"integer","minimum":0,"maximum":8191},
                              "width":{"type":"integer","minimum":1,"maximum":8192},
                              "height":{"type":"integer","minimum":1,"maximum":8192}}},
            "items":{"type":"array","minItems":1,"maxItems":64,"items":{
                "type":"object","additionalProperties":false,"required":["itemId","role"],
                "properties":{"itemId":{"type":"string","format":"uuid"},
                              "role":{"enum":["image:front","depth:front"]}}
            }},
            "sharedSourceId":{"type":"string","format":"uuid"},
            "inventoryOperationId":{"type":"string","format":"uuid"},
            "componentIds":{"type":"array","items":{"type":"string","pattern":"^[a-f0-9]{24}$"},
                "minItems":1,"maxItems":8,"uniqueItems":true},
            "assignments":{"type":"array","minItems":1,"maxItems":MAX_PARTITION_ROWS,"items":{
                "type":"object","additionalProperties":false,"required":["componentId","itemId","faceIndices"],
                "properties":{
                    "componentId":{"type":"string","pattern":"^[a-f0-9]{24}$"},
                    "itemId":{"type":"string","format":"uuid"},
                    "faceIndices":{"type":"array","minItems":1,"maxItems":MAX_PARTITION_ROW_FACES,
                        "uniqueItems":true,"items":{"type":"integer","minimum":0,"maximum":u32::MAX}}
                }
            }}
        }),
        &["projectId", "id", "expectedRevision", "mode"],
    );
    result["oneOf"] = json!([
        {"properties":{"mode":{"const":"inventory"}},"required":["sharedSourceId"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["items"]},{"required":["size"]},{"required":["itemId"]},{"required":["inventoryOperationId"]},{"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"inspect"}},"required":["sharedSourceId","inventoryOperationId","componentIds"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["items"]},{"required":["size"]},{"required":["itemId"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"partition"}},"required":["sharedSourceId","inventoryOperationId","assignments"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["items"]},{"required":["size"]},{"required":["itemId"]},{"required":["componentIds"]}]}},
        {"properties":{"mode":{"const":"assemble"}},
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["items"]},{"required":["size"]},{"required":["itemId"]},{"required":["sharedSourceId"]},{"required":["inventoryOperationId"]},
                           {"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"foliage"}},"required":["itemId"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["items"]},{"required":["size"]},{"required":["sharedSourceId"]},{"required":["inventoryOperationId"]},
                           {"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"sheet"}},"required":["items"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},{"required":["itemId"]},{"required":["sharedSourceId"]},{"required":["inventoryOperationId"]},
                           {"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"crop"}},"required":["itemId","role","sourceArtifactId","expectedSourceSha256","rect"],
            "if":{"required":["sourceKind"]},
            "then":{"properties":{"sourceArtifactId":{"pattern":"^[a-f0-9]{64}$"}},"not":{"required":["sourceRole"]}},
            "else":{"properties":{"sourceArtifactId":{"format":"uuid"}}},
            "not":{"anyOf":[{"required":["items"]},{"required":["size"]},{"required":["sharedSourceId"]},
                           {"required":["inventoryOperationId"]},{"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"guide"}},
            "oneOf":[
                {"required":["sharedSourceId"],"not":{"anyOf":[{"required":["itemId"]},{"required":["sourceArtifactId"]},{"required":["expectedSourceSha256"]}]}},
                {"required":["itemId","sourceArtifactId","expectedSourceSha256"],
                  "properties":{"sourceArtifactId":{"format":"uuid"}},"not":{"required":["sharedSourceId"]}}
            ],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["rect"]},{"required":["role"]},
                           {"required":["items"]},{"required":["size"]},{"required":["inventoryOperationId"]},
                           {"required":["componentIds"]},{"required":["assignments"]}]}},
        {"properties":{"mode":{"const":"normalize"}},"required":["itemId","views"],
            "not":{"anyOf":[{"required":["sourceKind"]},{"required":["sourceRole"]},{"required":["sourceArtifactId"]},
                           {"required":["expectedSourceSha256"]},{"required":["rect"]},{"required":["role"]},
                           {"required":["items"]},{"required":["size"]},{"required":["sharedSourceId"]},
                           {"required":["inventoryOperationId"]},{"required":["componentIds"]},{"required":["assignments"]}]}}
    ]);
    result["allOf"] = json!([{
        "if":{"properties":{"mode":{"not":{"const":"normalize"}}}},
        "then":{"not":{"anyOf":[{"required":["width"]},{"required":["height"]},{"required":["padding"]},{"required":["views"]}]}}
    }]);
    result
}

fn asset_job_validate_schema() -> J {
    let native = json!({"type":"string","pattern":"^asset-studio-job-[A-Za-z0-9]{12}$"});
    let mut result = schema(
        json!({"projectId":{"type":"string"},"assetId":{"type":"string"},"id":{"type":"string"}}),
        &["projectId", "id"],
    );
    result["oneOf"] = json!([
        {"properties":{"id":native},"not":{"required":["assetId"]}},
        {"properties":{"id":{"not":native}},"required":["assetId"]}
    ]);
    result
}

fn model_import_schema() -> J {
    let mut result = schema(
        json!({"projectId":{"type":"string"},"id":{"type":"string"},
            "itemId":{"type":"string","format":"uuid"},"stage":{"const":"material"},
            "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
            "operationId":{"type":"string","format":"uuid"},
            "paths":{"type":"array","minItems":1,"maxItems":1,"items":{"type":"string","maxLength":183}},
            "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
            "expectedSidecars":{"type":"array","maxItems":31,"items":{"type":"object","additionalProperties":false,
                "required":["relativePath","expectedSha256"],"properties":{"relativePath":{"type":"string"},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}}
        }),
        &[
            "projectId",
            "id",
            "itemId",
            "expectedRevision",
            "paths",
            "expectedSha256",
        ],
    );
    result["oneOf"] = json!([
        {"required":["operationId"],"not":{"required":["stage"]}},
        {"required":["stage"],"not":{"required":["operationId"]}}
    ]);
    result
}

fn return_map_schema() -> J {
    let mut result = schema(
        json!({"projectId":{"type":"string"},"id":{"type":"string"},
            "stage":{"type":"string","enum":["geometry","material"]},
            "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
            "operationId":{"type":"string","format":"uuid"},
            "itemId":{"type":"string","format":"uuid"},
            "artifactIds":{"type":"array","minItems":1,"maxItems":1,
                "items":{"type":"string","format":"uuid"}},
            "assignments":{"type":"array","minItems":1,"maxItems":4,
                "items":schema(json!({"artifactId":{"type":"string","format":"uuid"},
                    "itemId":{"type":"string","format":"uuid"}}),&["artifactId","itemId"])}}),
        &["projectId","id","expectedRevision","stage"],
    );
    result["oneOf"] = json!([
        {"properties":{"stage":{"const":"geometry"}},"required":["operationId","itemId","artifactIds"],"not":{"required":["assignments"]}},
        {"properties":{"stage":{"const":"material"}},"required":["itemId","artifactIds"],"not":{"anyOf":[{"required":["operationId"]},{"required":["assignments"]}]}},
        {"properties":{"stage":{"const":"material"}},"required":["assignments"],"not":{"anyOf":[{"required":["operationId"]},{"required":["itemId"]},{"required":["artifactIds"]}]}}
    ]);
    result
}

fn return_submit_schema() -> J {
    let mut result = schema(
        json!({"projectId":{"type":"string"},"id":{"type":"string"},
            "stage":{"type":"string","enum":["geometry","material"]},
            "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
            "operationId":{"type":"string","format":"uuid"},
            "assignments":{"type":"array","minItems":1,"maxItems":4,
                "items":schema(json!({"artifactId":{"type":"string","format":"uuid"},
                    "itemId":{"type":"string","format":"uuid"}}),&["artifactId","itemId"])}}),
        &[
            "projectId",
            "id",
            "expectedRevision",
            "stage",
            "assignments",
        ],
    );
    result["oneOf"] = json!([
        {"properties":{"stage":{"const":"geometry"},"assignments":{"maxItems":1}},"required":["operationId"]},
        {"properties":{"stage":{"const":"material"}},"not":{"required":["operationId"]}}
    ]);
    result
}

fn tool(name: &'static str, description: &'static str, read_only: bool, schema: J) -> Tool {
    Tool {
        name,
        description,
        read_only,
        schema,
    }
}
fn playback_tool(name:&'static str,description:&'static str,option:Option<&str>) -> Tool {
    let target=json!({"type":"object","additionalProperties":false,
        "required":["projectId","windowInstance","assetId","currentSha256","candidateSha256","clip","durationMs","proof"],
        "properties":{
            "projectId":{"type":"string","maxLength":96},"windowInstance":{"type":"string","format":"uuid"},
            "assetId":{"type":"string","maxLength":96},"currentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
            "candidateSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
            "clip":{"type":"string","minLength":1,"maxLength":120},
            "durationMs":{"type":"integer","minimum":1},"proof":{"type":"string","format":"uuid"}
        }});
    let mut fields=json!({"projectId":{"type":"string","maxLength":96},
        "commandId":{"type":"string","format":"uuid"},"comparisonTarget":target});
    let mut keys=vec!["projectId","commandId","comparisonTarget"];
    match option {
        Some("animation") => {
            keys.push("animation");
            fields["animation"]=json!({"type":"string","minLength":1,"maxLength":120});
            fields["speed"]=json!({"type":"number","minimum":0.25,"maximum":2,"default":1});
        }
        Some("time") => {
            keys.push("time");
            fields["time"]=json!({"type":"number","minimum":0,"description":"Absolute seconds with millisecond precision."});
        }
        _ => {}
    }
    tool(name,description,false,schema(fields,&keys))
}

fn first_send_recovery_navigation(a:&serde_json::Map<String,J>)->Result<crate::ui_context_live::NavigationCommand,String>{
    if a.keys().any(|key|!matches!(key.as_str(),"projectId"|"characterId"|"expectedRevision"
        |"expectedSourceSha256s"|"commandId"|"navigationTarget")) || a["navigationTarget"]["screen"]!="characters" {
        return Err("Supply only the exact pending Character and a current Characters navigation target.".into());
    }
    serde_json::from_value(json!({"id":a["commandId"],"target":"characters","from":a["navigationTarget"],
        "production":{"characterId":a["characterId"],"expectedRevision":a["expectedRevision"],"stepKey":"source"}}))
        .map_err(|_| "Pass an exact Character and live Characters navigation target.".into())
}

#[test]
fn first_send_repair_only_builds_fixed_source_navigation(){
    let args=json!({"projectId":"project-own","characterId":"character-abc123","expectedRevision":3,
        "expectedSourceSha256s":[],"commandId":"c941770f-d59e-41da-822d-a55d6d23985b",
        "navigationTarget":{"projectId":"project-own","windowInstance":"4b01b576-6071-4e18-bf54-aa7f66d3c635",
            "screen":"characters","screenProof":"8b66c853-5b39-4334-ae83-22aa231ddee8"}});
    let value=serde_json::to_value(first_send_recovery_navigation(args.as_object().unwrap()).unwrap()).unwrap();
    assert_eq!(value["production"],json!({"characterId":"character-abc123","expectedRevision":3,"stepKey":"source"}));
    let mut foreign=args.clone();
    foreign["navigationTarget"]["screen"]=json!("notebook");
    assert!(first_send_recovery_navigation(foreign.as_object().unwrap()).is_err());
    let mut injected=args;
    injected["sessionId"]=json!("synthetic-other-session");
    assert!(first_send_recovery_navigation(injected.as_object().unwrap()).is_err());
}

fn playback_milli(value:&J, max:u32) -> R<u32> {
    let value=value.as_f64().map(|v|v*1000.)
        .filter(|n| n.is_finite() && *n>=0. && *n<=f64::from(max) && (*n - n.round()).abs()<=0.000_001)
        .ok_or("Supply a bounded number with at most three decimal places.")?;
    Ok(value.round() as u32)
}

fn catalog_submit_schema() -> J {
    let uuid = json!({"type":"string","format":"uuid"});
    let vec3 = |positive: bool| {
        let item = if positive {
            json!({"type":"number","exclusiveMinimum":0})
        } else {
            json!({"type":"number"})
        };
        json!({"type":"array","minItems":3,"maxItems":3,"items":item})
    };
    let item = schema(
        json!({
            "id":uuid,"name":{"type":"string","minLength":1,"maxLength":240},
            "route":{"enum":["module","shared-prop","foliage"]},
            "dimensions":vec3(true),"views":{"type":"array","uniqueItems":true,"maxItems":4,"items":{"enum":["front","back","side","top"]}},
            "viewType":{"enum":["wall","window","roof","other",null]},"depthEnabled":{"type":"boolean"}
        }),
        &["name", "route"],
    );
    let transform = schema(
        json!({
            "position":vec3(false),"rotation":vec3(false),"scale":vec3(true)
        }),
        &["position", "rotation", "scale"],
    );
    let instance = schema(
        json!({
            "id":uuid,"masterItemId":uuid,"transform":transform,
            "placementConfidence":{"enum":["source-supported","inferred","uncertain"]},
            "placementEvidence":{"type":"string","minLength":1,"maxLength":1000}
        }),
        &["masterItemId", "transform"],
    );
    let revision = json!({"type":"integer","minimum":0,"maximum":9007199254740991u64});
    schema(
        json!({
            "projectId":{"type":"string"},"id":{"type":"string"},
            "expectedRevision":revision,"expectedJobRevision":revision,
            "items":{"type":"array","maxItems":1000,"items":item},
            "instances":{"type":"array","maxItems":10000,"items":instance},
            "assumptions":{"type":"array","items":{"type":"string","minLength":1,"maxLength":1000}}
        }),
        &["projectId", "id", "expectedRevision", "items"],
    )
}
fn mesh_zip_schema(stage: bool) -> J {
    let archive = schema(
        json!({"fileName":{"type":"string","maxLength":160},
        "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
        &["fileName", "expectedSha256"],
    );
    let mut properties = json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
        "expectedRevision":{"type":"integer","minimum":0},
        "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
            "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},"archive":archive,
        "expectedStage":{"enum":["receive-mesh","receive-segments"],"description":"Defaults to receive-mesh. Required for segmented returns."}});
    let mut required = vec![
        "projectId",
        "characterId",
        "expectedRevision",
        "expectedSourceSha256s",
        "archive",
    ];
    if stage {
        let input = schema(
            json!({"entryName":{"type":"string","maxLength":240},
            "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
            &["entryName", "expectedSha256"],
        );
        properties["head"] = input.clone();
        properties["body"] = input;
        properties["idempotencyKey"] = json!({"type":"string","pattern":"^[A-Za-z0-9_.-]{1,96}$","description":"Optional exact replay while the published route revision is still current."});
        required.extend(["head", "body"]);
    } else {
        properties["entryNames"] = json!({"type":"array","minItems":2,"maxItems":2,
            "uniqueItems":true,"items":{"type":"string","maxLength":240}});
    }
    schema(properties, &required)
}

fn mesh_candidate_history_schema(restore: bool) -> J {
    let mut keys = json!({
        "projectId":{"type":"string"}, "id":{"type":"string","description":"Exact native character card ID"},
        "slotId":{"enum":["mesh-head","mesh-body","segmented-head","segmented-body"]},
        "expectedRevision":{"type":"integer","minimum":0},
        "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
            "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}}
    });
    let mut required = vec![
        "projectId",
        "id",
        "slotId",
        "expectedRevision",
        "expectedSourceSha256s",
    ];
    if restore {
        keys["candidateId"] = json!({"type":"string","pattern":"^native-(mesh-head|mesh-body|segmented-head|segmented-body)-v[1-8]$"});
        keys["expectedSha256"] = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
        keys["idempotencyKey"] = json!({"type":"string","minLength":8,"maxLength":200});
        required.extend(["candidateId", "expectedSha256", "idempotencyKey"]);
    }
    schema(keys, &required)
}

fn manual_view_prompt_schema(save: bool) -> J {
    let mut fields = json!({
        "projectId":{"type":"string"}, "id":{"type":"string","description":"Exact native character card ID"},
        "expectedRevision":{"type":"integer","minimum":0},
        "groupId":{"type":"string","minLength":1,"maxLength":48,"pattern":"^[a-z][a-z0-9_]*$","description":"Required for texture-reference prompts. Exact current native group ID."},
        "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
            "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}}
    });
    let mut required = vec![
        "projectId",
        "id",
        "expectedRevision",
        "expectedSourceSha256s",
    ];
    if save {
        fields["outputs"] = json!({"type":"array","minItems":1,"maxItems":8,"items":schema(
            json!({"slotId":{"type":"string","pattern":"^((reference|depth)-(head|body)-(front|back|left|right)|texture-reference-([0-9]|[1-3][0-9]|4[0-7])-(front|back))$"},
                "lineageHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "prompt":{"type":"string","minLength":24,"maxLength":20000}}),
            &["slotId", "lineageHash", "prompt"])});
        required.push("outputs");
    } else {
        fields["purpose"] =
            json!({"type":"string","enum":["color","depth","texture-reference"],"default":"color"});
    }
    schema(fields, &required)
}

fn catalog() -> Vec<Tool> {
    let list = || {
        schema(
            json!({"query":{"type":"string","maxLength":500},"limit":{"type":"integer","minimum":1,"maximum":500},"offset":{"type":"integer","minimum":0}}),
            &[],
        )
    };
    let create = || {
        schema(
            json!({"name":{"type":"string","minLength":1,"maxLength":240},"data":{"type":"object"},"idempotencyKey":{"type":"string","minLength":8,"maxLength":200}}),
            &["name"],
        )
    };
    let edit = || {
        schema(
            json!({"id":{"type":"string"},"name":{"type":"string","maxLength":240},"data":{"type":"object"},"expectedRevision":{"type":"integer","minimum":0}}),
            &["id", "expectedRevision"],
        )
    };
    vec![
        tool(
            "project_get_context",
            "Read only the native project this session was explicitly opened for.",
            true,
            list(),
        ),
        tool(
            "ui_get_context",
            "Read live, paint-acknowledged context only for this project's explicitly connected native window. A normal project config does not grant live UI access. No navigation or writes.",
            true,
            schema(json!({"projectId":{"type":"string","maxLength":96}}), &["projectId"]),
        ),
        tool(
            "viewer_set_view",
            "Set a literal orthographic preset on the exact painted Character Model Review frame. Requires the separately enabled temporary camera-control config and cameraTarget from ui_get_context. No capture, navigation, or model edits. Success means the target frame was painted.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},
                "commandId":{"type":"string","format":"uuid"},
                "preset":{"type":"string","enum":["front","right","left","back","top"]},
                "cameraTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","ownerId","slot","revisionSha256","presentedViewId"],
                    "properties":{
                        "projectId":{"type":"string","maxLength":96},
                        "windowInstance":{"type":"string","format":"uuid"},
                        "ownerId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                        "slot":{"type":"string","enum":["current","candidate","previous"]},
                        "revisionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "presentedViewId":{"type":"string","format":"uuid"}
                    }}
            }), &["projectId","commandId","preset","cameraTarget"]),
        ),
        tool(
            "export_create",
            "Prepare one exact already-approved Character final GLB and editable source for the human to save as a verified package. Read currentFinalDelivery from guided_workflow_get with includeFinalDeliveries and use the fresh deliveryIssueTarget from temporary navigation. No output path, copying, registration, approval or Blender before the user confirms.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},
                "commandId":{"type":"string","format":"uuid"},
                "expectedRevision":{"type":"integer","minimum":1},
                "finalGlbSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "deliveryIssueTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","characterId","cardGeneration","proof"],
                    "properties":{
                        "projectId":{"type":"string","maxLength":96},
                        "windowInstance":{"type":"string","format":"uuid"},
                        "characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                        "cardGeneration":{"type":"integer","minimum":0},
                        "proof":{"type":"string","format":"uuid"}
                    }}
            }), &["projectId","commandId","expectedRevision","finalGlbSha256","deliveryIssueTarget"]),
        ),
        tool(
            "blender_export",
            "Open the exact approved Character's FBX or OBJ export confirmation in the live native window. The person chooses the folder; the call does not export, start Blender or supply a path. For the existing GLB and editable BLEND bundle use export_create.",
            false,
            schema(json!({"projectId":{"type":"string"},"commandId":{"type":"string","format":"uuid"},
                "deliveryIssueTarget":{"type":"object"},"expectedRevision":{"type":"integer","minimum":1},
                "finalGlbSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},"format":{"enum":["fbx","obj"]}}),
                &["projectId","commandId","deliveryIssueTarget","expectedRevision","finalGlbSha256","format"]),
        ),
        tool(
            "blender_job_list",
            "List local job receipts for actual, manually confirmed Character FBX/OBJ Blender exports. A saved spawn without an outcome does not prove the job is running. Never starts Blender, writes the project, or returns paths and raw logs.",
            true,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string","maxLength":96},
                "limit":{"type":"integer","minimum":1,"maximum":100},
                "offset":{"type":"integer","minimum":0,"maximum":2048}}), &["projectId"]),
        ),
        tool(
            "blender_job_events",
            "Read recorded process-start and export outcome events for one exact local Character Blender job. Does not expose the process identity, output paths, logs, or current liveness.",
            true,
            schema(json!({"projectId":{"type":"string"},"jobId":{"type":"string","format":"uuid"}}),
                &["projectId","jobId"]),
        ),
        tool(
            "blender_job_cancel",
            "Open the cancellation confirmation for one exact live native Character FBX/OBJ export. Get its fresh exportCancelTarget from ui_get_context. This does not request a process stop or report cancellation; the person must confirm on the native screen.",
            false,
            schema(json!({"projectId":{"type":"string"},"commandId":{"type":"string","format":"uuid"},
                "exportCancelTarget":{"type":"object"}}), &["projectId","commandId","exportCancelTarget"]),
        ),
        tool(
            "export_recreate",
            "Prepare recovery of one exact previously issued Character final bundle in the live native UI. Read its saved ID from guided_workflow_get with includeFinalDeliveries. Requires temporary navigation access and the fresh deliveryRecoveryTarget. The user chooses the folder and verifies/copies; the tool never copies, rebuilds, opens a folder picker or accepts a path.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},
                "commandId":{"type":"string","format":"uuid"},
                "deliveryId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "deliveryRecoveryTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","characterId","cardGeneration","proof"],
                    "properties":{
                        "projectId":{"type":"string","maxLength":96},
                        "windowInstance":{"type":"string","format":"uuid"},
                        "characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                        "cardGeneration":{"type":"integer","minimum":0},
                        "proof":{"type":"string","format":"uuid"}
                    }}
            }), &["projectId","commandId","deliveryId","deliveryRecoveryTarget"]),
        ),
        tool(
            "viewer_select_part",
            "Select an exact visible mesh-node row in an already-open managed Character or Asset Model Review. Use sceneParts.target and the displayed nodeIndex from ui_get_context with explicit temporary navigation access. Does not hide or edit a mesh.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},
                "commandId":{"type":"string","format":"uuid"},
                "nodeIndex":{"type":"integer","minimum":0},
                "sceneTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","ownerId","slot","revisionSha256","proof"],
                    "properties":{
                        "projectId":{"type":"string","maxLength":96},
                        "windowInstance":{"type":"string","format":"uuid"},
                        "ownerId":{"type":"string","maxLength":96},
                        "slot":{"type":"string","enum":["current","candidate","previous"]},
                        "revisionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "proof":{"type":"string","format":"uuid"}
                    }}
            }), &["projectId","commandId","nodeIndex","sceneTarget"]),
        ),
        playback_tool("viewer_play_animation","Play the exact shared clip in an already open, opted-in managed Current/Candidate comparison. Provide comparisonPlayback.target from ui_get_context. Confirms actual paired rendering; never opens a model or edits the project.",Some("animation")),
        playback_tool("viewer_pause_animation","Pause an opted-in live managed Current/Candidate comparison on the last actually rendered shared sample. Requires the fresh comparison target.",None),
        playback_tool("viewer_seek_animation","Pause and seek to an exact time in seconds in the opted-in live managed Current/Candidate comparison. Requires the fresh comparison target and confirms the actual rendered pair.",Some("time")),
        playback_tool("viewer_rest_pose","Show the authored rest pose, not animation time zero, in the opted-in live managed Current/Candidate comparison. Requires the fresh comparison target.",None),
        tool(
            "model_workbench_open",
            "Open the exact approved Module's native Workbench panel from the currently visible Geometry stage. Requires temporary navigation access and the fresh moduleGeometryTarget from ui_get_context. Does not launch Blender, edit a project or confirm a rendered model.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},
                "commandId":{"type":"string","format":"uuid"},
                "assetItemId":{"type":"string","format":"uuid"},
                "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "moduleGeometryTarget":{"type":"object","additionalProperties":false,
                  "required":["projectId","windowInstance","proof","jobId","revision"],
                  "properties":{
                    "projectId":{"type":"string","maxLength":96},
                    "windowInstance":{"type":"string","format":"uuid"},
                    "proof":{"type":"string","format":"uuid"},
                    "jobId":{"type":"string","maxLength":160},
                    "revision":{"type":"integer","minimum":0}
                  }}
            }), &["projectId","commandId","assetItemId","artifactId","moduleGeometryTarget"]),
        ),
        tool(
            "ui_navigate",
            "Switch an opted-in native window to a top-level screen or a bound saved stage and wait for its paint. Opening a saved Asset Studio stage never starts readiness checks. Requires a fresh navigationTarget from ui_get_context. No paths, model edits, draft discard, stage changes or asset adoption.",
            false,
            {
                let screens=json!({"type":"string","enum":["dashboard","projects","characters","assets","gallery","notebook","planner","unity-activity","settings"]});
                schema(json!({
                    "projectId":{"type":"string","maxLength":96},
                    "commandId":{"type":"string","format":"uuid"},
                    "screen":screens,
                    "productionTarget":{"type":"object","additionalProperties":false,
                        "required":["characterId","expectedRevision","stepKey"],
                        "properties":{
                            "characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                            "expectedRevision":{"type":"integer","minimum":0},
                            "stepKey":{"type":"string","minLength":1,"maxLength":40}
                        }},
                    "assetTarget":{"type":"object","additionalProperties":false,
                        "required":["assetJobId","expectedWorkflowRevision","savedStage"],
                        "properties":{
                            "assetJobId":{"type":"string","maxLength":160},
                            "expectedWorkflowRevision":{"type":"integer","minimum":0},
                            "savedStage":{"type":"string","enum":["source","composition","images","geometry","assembly"]}
                        }},
                    "navigationTarget":{"type":"object","additionalProperties":false,
                        "required":["projectId","windowInstance","screen","screenProof"],
                        "properties":{
                            "projectId":{"type":"string","maxLength":96},
                            "windowInstance":{"type":"string","format":"uuid"},
                            "screen":screens,
                            "screenProof":{"type":"string","format":"uuid"}
                        }}
                }), &["projectId","commandId","screen","navigationTarget"])
            },
        ),
        tool(
            "project_get_status",
            "Read totals and pending model reviews in this native project.",
            true,
            list(),
        ),
        tool(
            "character_list_deleted",
            "List archived native Character cards in this project. Saved files, stages and links are retained.",
            true,
            schema(json!({"projectId":{"type":"string"},"query":{"type":"string","maxLength":500},"offset":{"type":"integer","minimum":0},"limit":{"type":"integer","minimum":1,"maximum":200}}), &["projectId"]),
        ),
        tool(
            "character_delete_preview",
            "Preview reversible archive or restore for one exact native Character. This does not change any files, stage or selection.",
            true,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"mode":{"type":"string","enum":["archive","restore"]}}), &["projectId","id","mode"]),
        ),
        tool(
            "character_delete",
            "Reversibly archive one exact native Character using a fresh matching preview SHA-256. Files and linked records are retained.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"previewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}), &["projectId","id","previewSha256"]),
        ),
        tool(
            "character_restore",
            "Restore one exact archived native Character using a fresh matching restore preview SHA-256. Does not select, advance or open the card.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"previewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}), &["projectId","id","previewSha256"]),
        ),
        tool(
            "blender_uv_surface",
            "From the exact current managed Character Texture repair BLEND, mask saves a UV region PNG, capture saves corner state, and restore builds one separately audited BLEND candidate from an exact saved snapshot ID. No mode replaces the approved BLEND, edits the route, or accepts the candidate.",
            false,
            {
                let mut shape = schema(json!({"mode":{"type":"string","enum":["mask","capture","restore"]},
                    "projectId":{"type":"string"},"characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedBlendSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "snapshotId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "object":{"type":"string","minLength":1,"maxLength":160},"uvLayer":{"type":"string","minLength":1,"maxLength":120},
                    "width":{"type":"integer","minimum":4,"maximum":4096},"height":{"type":"integer","minimum":4,"maximum":4096},
                    "materialName":{"type":["string","null"],"minLength":1,"maxLength":160},
                    "faceIndices":{"type":"array","maxItems":32768,"uniqueItems":true,"items":{"type":"integer","minimum":0,"maximum":u32::MAX}}}),
                    &["mode","projectId","characterId","expectedRevision","expectedBlendSha256"]);
                shape["allOf"] = json!([{
                    "if":{"properties":{"mode":{"const":"mask"}}},
                    "then":{"required":["object","uvLayer","width","height"]},
                    "else":{"not":{"anyOf":[{"required":["object"]},{"required":["uvLayer"]},
                        {"required":["width"]},{"required":["height"]},{"required":["materialName"]},
                        {"required":["faceIndices"]}]}}
                }, {
                    "if":{"properties":{"mode":{"const":"restore"}}},
                    "then":{"required":["snapshotId"]},
                    "else":{"not":{"required":["snapshotId"]}}
                }]);
                shape
            },
        ),
        tool(
            "guided_character_create",
            "File a new native Character at Source artwork in this project with an explicit creation key. Identical retries return the same card. No selection, reference attachment, Planner link, generation, or stage advance.",
            false,
            schema(json!({
                "projectId":{"type":"string","pattern":"^project-[A-Za-z0-9]{12}$"},
                "name":{"type":"string","minLength":1,"maxLength":64},
                "description":{"type":"string","maxLength":4000},
                "idempotencyKey":{"type":"string","minLength":8,"maxLength":200}
            }), &["projectId", "name", "idempotencyKey"]),
        ),
        tool(
            "guided_workflow_get",
            "Read saved stages and immutable input metadata for one native character. Request includeFinalDeliveries for retained exact final-copy receipts, not destination paths.",
            true,
            schema(json!({"id":{"type":"string"},"includeFinalDeliveries":{"type":"boolean"}}), &["id"]),
        ),
        tool(
            "guided_source_add",
            "Copy one exact saved image from an active native Gallery concept into an existing character's active Source artwork stage. Read sourceAttachment from guided_workflow_get and the concept ID, revision and image SHA-256 from reference_list. No character selection, stage advance, approval, paths, or generation.",
            false,
            schema(
                json!({
                    "projectId":{"type":"string","pattern":"^project-[A-Za-z0-9]{12}$"},
                    "id":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "expectedSourceSha256s":{"type":"array","maxItems":40,"uniqueItems":true,
                        "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "conceptId":{"type":"string","pattern":"^concept-[A-Za-z0-9]{12}$"},
                    "conceptRevision":{"type":"integer","minimum":1,"maximum":9007199254740991u64},
                    "imageSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                }),
                &["projectId", "id", "expectedRevision", "expectedSourceSha256s",
                  "conceptId", "conceptRevision", "imageSha256"],
            ),
        ),
        tool(
            "guided_next_actions_get",
            "Read the next available character production stage and its missing file slots.",
            true,
            schema(json!({"id":{"type":"string"}}), &["id"]),
        ),
        tool(
            "asset_list",
            "List native asset cards and their saved review slots.",
            true,
            list(),
        ),
        tool(
            "asset_get",
            "Read one native asset card and its saved review slots.",
            true,
            schema(json!({"id":{"type":"string"}}), &["id"]),
        ),
        tool(
            "texture_annotation_list",
            "List saved Assets pixel notes on an exact Current/Candidate GLB, or native brush drafts on an exact approved Character Texture repair BLEND and workflow revision. Character map bindings are checked with a temporary local Blender inspection. No project writes, agent or mask publication.",
            true,
            annotation_read_schema(false),
        ),
        tool(
            "texture_annotation_get",
            "Read one exact Assets noteId from texture_annotation_list or a Character's exact fresh draftSha256 with the same Character, workflow revision and approved BLEND. Bounded metadata and pages of original-image brush strokes; may verify with local Blender. No writes or mask exports.",
            true,
            annotation_read_schema(true),
        ),
        tool(
            "texture_annotation_prepare_repair",
            "Prepare a local repair request for an exact Assets pixel note, or for an exact saved Character brush draft and defect note. For Character, provide the approved BLEND, workflow revision and one fresh draftSha256 or two to eight fresh draftSha256s; stores one portable request and separate original/marked/mask files per selected map. Local Blender verifies every map before registration. No repair, provider, approval or caller destination.",
            false,
            annotation_prepare_schema(),
        ),
        tool(
            "asset_job_create",
            "Save an Asset Studio Composite or Prop Set draft at Source in this project. Stores the brief and image workflow preference, but does not import a source, create an asset card, or start generation.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"name":{"type":"string","maxLength":240},
                    "mode":{"enum":["composite","prop-set"]},"imageGenerationMode":{"enum":["codex","manual"]},
                    "target":{"type":"string","maxLength":4000}}),
                &["projectId", "name", "mode", "target"],
            ),
        ),
        tool(
            "asset_job_list",
            "List saved native manual Prop jobs by default, or Asset Studio drafts if mode is composite or prop-set. assetId is only for manual Prop jobs.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"assetId":{"type":"string"},
                "mode":{"enum":["composite","prop-set"]},"query":{"type":"string","maxLength":500},
                "limit":{"type":"integer","minimum":1,"maximum":100},"offset":{"type":"integer","minimum":0}}),
                &["projectId"],
            ),
        ),
        tool(
            "asset_job_get",
            "Read an exact Asset Studio draft within its project (omit assetId), or a native manual Prop job by project, assetId and id. Draft promptTarget checks an exact Manual Images image:front lineage by default; promptTarget.mode:'batch' checks one exact supported required color, foliage or depth role. Status never includes prompt text, preparation text or paths. Read only.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"assetId":{"type":"string"},"id":{"type":"string"},
                    "promptTarget":manual_prompt_target_schema()}),
                &["projectId", "id"],
            ),
        ),
        tool(
            "asset_job_update",
            "Update one active Asset Studio draft: Source brief, exact sourceCrop, a sourceGallery attachment (or exact replaceSourceSha256 before cataloguing and Planner linking), or one separate adjacent stage transition. A transition requires stage and expectedStage and uses normal native readiness checks; it changes saved navigation only, not approval or build readiness. Use the exact project, draft ID and job.revision from asset_job_get. No jumps, automatic source replacement, approval or generation.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedStage":{"enum":["source","composition","images","geometry","assembly"]},
                "stage":{"enum":["source","composition","images","geometry","assembly"]},
                "name":{"type":"string","maxLength":240},"target":{"type":"string","maxLength":4000},
                "inclusions":{"type":"array","maxItems":256,"items":{"type":"string","maxLength":500}},
                "exclusions":{"type":"array","maxItems":256,"items":{"type":"string","maxLength":500}},
                "dimensions":{"type":"string","maxLength":500},
                "sourceGallery":{"type":"object","additionalProperties":false,
                    "required":["conceptId","conceptRevision","imageSha256"],"properties":{
                        "conceptId":{"type":"string"},"conceptRevision":{"type":"integer","minimum":1},
                        "imageSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                        "replaceSourceSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"}
                    }},
                "expectedSourceSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                "sourceCrop":{"type":["object","null"],"additionalProperties":false,
                    "required":["x","y","width","height"],"properties":{
                        "x":{"type":"integer","minimum":0},"y":{"type":"integer","minimum":0},
                        "width":{"type":"integer","minimum":2},"height":{"type":"integer","minimum":2}
                    }}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "asset_job_manual_image_prompts_save",
            "Save text only in Manual Images. Omit mode for one strict module/shared-prop image:front output. Explicit mode:'batch' accepts 1–8 exact required color, foliage or eligible depth outputs, reporting each result and committing eligible new text once. Use both current revisions and the exact lineage from a checked local packet or asset_job_get promptTarget. Does not overwrite current text or generate/import/review images or change stages.",
            false,
            manual_prompt_save_schema(),
        ),
        tool(
            "asset_job_list_deleted",
            "List archived native Asset Studio drafts, with saved stage and archive generation. Files and linked records are retained.",
            true,
            schema(json!({"projectId":{"type":"string"},"query":{"type":"string"},"offset":{"type":"integer"},"limit":{"type":"integer"}}), &["projectId"]),
        ),
        tool(
            "asset_job_delete_preview",
            "Read a matching preview for reversible archive or restore of one exact Asset Studio draft. Does not change files, stage or selection.",
            true,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"mode":{"enum":["archive","restore"]}}), &["projectId","id","mode"]),
        ),
        tool(
            "asset_job_delete",
            "Reversibly archive one exact native Asset Studio draft with its matching archive preview SHA-256. Never removes its files, history or linked records.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"previewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}), &["projectId","id","previewSha256"]),
        ),
        tool(
            "asset_job_restore",
            "Restore the exact archived native Asset Studio draft at its saved stage using its matching restore preview SHA-256. Does not open the draft or advance.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},"previewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}), &["projectId","id","previewSha256"]),
        ),
        tool(
            "asset_job_image_context",
            "Read the current exact Manual Images return context for one native Asset Studio item and role. Does not stage an image or approve it. Depth requires the exact accepted paired Color.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "itemId":{"type":"string","format":"uuid"},"role":{"type":"string","maxLength":80},
                    "kind":{"enum":["color","depth"]}}),
                &["projectId","id","itemId","role","kind"],
            ),
        ),
        tool(
            "asset_job_image_stage",
            "Stage one exact project-local PNG/JPEG/WebP color or grayscale PNG depth image for manual review in Asset Studio. Read asset_job_image_context and use production-image-inbox/<filename>. Supply its exact file SHA-256. Never accepts, replaces approved images, dispatches generation, or changes the stage.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "itemId":{"type":"string","format":"uuid"},"role":{"type":"string","maxLength":80},
                    "kind":{"enum":["color","depth"]},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "expectedContextSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "relativePath":{"type":"string","maxLength":183}}),
                &["projectId","id","itemId","role","kind","expectedRevision","expectedContextSha256","expectedSha256","relativePath"],
            ),
        ),
        tool(
            "asset_job_submit_outputs",
            "File 1–8 project-local Manual Images outputs in a single native Asset Studio commit. Use mode manual-images, one shared revision, and each exact item/role/kind/context from asset_job_image_context. Depth still needs its human-accepted paired Color. Never approves, advances or dispatches generation. Other legacy output categories are not supported.",
            false,
            {
                let item = schema(json!({
                    "itemId":{"type":"string","format":"uuid"},"role":{"type":"string","maxLength":80},
                    "kind":{"enum":["color","depth"]},
                    "expectedContextSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "relativePath":{"type":"string","maxLength":183}
                }), &["itemId","role","kind","expectedContextSha256","expectedSha256","relativePath"]);
                schema(json!({
                    "projectId":{"type":"string"},"id":{"type":"string"},"mode":{"enum":["manual-images"]},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "outputs":{"type":"array","minItems":1,"maxItems":8,"items":item}
                }), &["projectId","id","mode","expectedRevision","outputs"])
            },
        ),
        tool(
            "asset_job_return_submit",
            "Submit registered models for review. For stage geometry, use the exact module, current workflow.revision, current photo operationId and one assignment from asset_job_return_map. For stage material, submit one to four distinct exact shared-prop source/item assignments and omit operationId. The material batch checks every binding and Blender result before one saved revision. Replays report duplicates. Neither branch approves or changes stages.",
            false,
            return_submit_schema(),
        ),
        tool(
            "asset_job_return_map",
            "Read exact owners and blockers at the current workflow.revision. Geometry requires one itemId, one source.id in artifactIds and the photo operationId. Material accepts one itemId with one artifactId, or one to four distinct {itemId, artifactId} assignments; omit operationId. Neither mode writes, runs Blender or approves a model.",
            true,
            return_map_schema(),
        ),
        tool(
            "asset_job_model_import",
            "Register one self-contained GLB or, for a Geometry module, a static binary FBX, loose OBJ or single-model ZIP from production-model-inbox. Supply workflow.revision and the original SHA-256; OBJ requires an exact expectedSidecars list. Converted formats retain exact source bytes alongside the verified GLB. For a module use current photo operationId and omit stage. For shared-prop material, use a self-contained GLB, static binary FBX, loose OBJ with exact expectedSidecars, or single-model ZIP with the exact archive SHA-256. Specify stage material instead of operationId, with current accepted separated geometry and original color Front. Registration returns a source.id, never a pending candidate or approval.",
            false,
            model_import_schema(),
        ),
        tool(
            "asset_job_shared_import",
            "Register one self-contained GLB, static binary FBX, loose OBJ or a single-model ZIP from production-model-inbox to a Geometry job's whole accepted shared-prop sheet. For FBX, OBJ and ZIP, pin the original file hash. OBJ requires an exact expectedSidecars list. The working GLB has a separate hash. Use workflow.revision from asset_job_get, sheetArtifactId from asset_job_shared_sheets and the file SHA-256. The source belongs to the job, not a member. No pending review, approval, split or stage change.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "sheetArtifactId":{"type":"string","format":"uuid"},
                    "paths":{"type":"array","minItems":1,"maxItems":1,
                        "items":{"type":"string","maxLength":183}},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedSidecars":{"type":"array","maxItems":31,"items":schema(
                        json!({"relativePath":{"type":"string"},"expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                        &["relativePath","expectedSha256"])}}),
                &[
                    "projectId",
                    "id",
                    "expectedRevision",
                    "sheetArtifactId",
                    "paths",
                    "expectedSha256",
                ],
            ),
        ),
        tool(
            "asset_job_shared_submit",
            "Verify one registered whole-sheet shared-prop GLB in local Blender and publish one pending shared source. Use the exact source.id from asset_job_shared_import, current accepted sheetArtifactId, and workflow revision. A fresh identical submission returns the existing pending or accepted ID; a rejected version is not reused. No approval, split, item assignment or stage advance.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "sheetArtifactId":{"type":"string","format":"uuid"},
                    "artifactId":{"type":"string","format":"uuid"}}),
                &[
                    "projectId",
                    "id",
                    "expectedRevision",
                    "sheetArtifactId",
                    "artifactId",
                ],
            ),
        ),
        tool(
            "asset_job_surface_run",
            "Run a bounded local surface operation, never approve or advance. Sheet uses the Images stage and every accepted shared-prop Front itemId and role in catalog order; the native size is 2048 and only a pending local PNG and map are prepared. Crop uses a proper pixel rectangle on one current accepted color view, pinned to its candidate ID and hash, and creates a separate Pending PNG. Omit sourceRole for the same slot, or give the exact accepted source role on the same item. For a job original, explicitly set sourceKind to job-original, omit sourceRole and pin the job's sourceArtifactId and SHA-256. Normalize pins each accepted Color role and pixel bounds, then prepares one common-canvas Pending batch. Guide renders one exact accepted shared Geometry source or independently approved Module or separated Shared Prop GLB to a local 512-pixel orthographic PNG and receipt without reviewing or advancing. Inventory, inspect and partition use one exact current human-accepted whole-sheet submission ID (workflow.sharedSources), not the registered artifact ID. Inspect needs the exact inventoryOperationId and 1–8 distinct componentIds. Partition needs that inventory and explicit assignments to accepted sheet itemIds (at most 10,000 rows, 100,000 faces per row, 200,000 total, every source face exactly once). Assemble uses only projectId, id and expectedRevision on a Composite draft in Assembly, checks every retained master and prepares a pending scene; Prop Sets do not build scenes. Foliage adds one exact Foliage itemId in Geometry, checks four accepted original alpha images and prepares a paired pending atlas and local cards. It does not launch Unity or use a provider.",
            false,
            surface_schema(),
        ),
        tool(
            "asset_job_components_list",
            "Read one verified completed shared inventory for a current accepted source. Page metadata by offset/limit (default 0/50); request local face indices only with one exact componentId plus optional faceOffset/faceLimit (default 0/100). Does not run Blender or modify the project.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "operationId":{"type":"string","format":"uuid"},
                    "offset":{"type":"integer","minimum":0,"maximum":crate::production::MAX_SHARED_COMPONENTS},
                    "limit":{"type":"integer","minimum":1,"maximum":100},
                    "componentId":{"type":"string","pattern":"^[a-f0-9]{24}$"},
                    "faceOffset":{"type":"integer","minimum":0,"maximum":crate::production::MAX_SHARED_INVENTORY_FACES},
                    "faceLimit":{"type":"integer","minimum":1,"maximum":1000}}),
                &["projectId", "id", "expectedRevision", "operationId"],
            ),
        ),
        tool(
            "asset_job_shared_sheets",
            "List the current accepted shared-prop sheet and its verified color/depth members. Use workflow.revision from asset_job_get. Returns [] if no sheet qualifies, including stale or damaged sheets. No export, paths, writes, or model submission.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "asset_job_photos_export",
            "Export accepted Geometry photos into a new managed package. Use workflow.revision from asset_job_get. Returns the project-relative directory, package-relative paths, role hashes, waiting slots and the optional exact shared sheet mapping receipt. Empty creates no operation. Each explicit export with files creates a new operation; use asset_job_photos_read with an exact retained operationId. No review, stage change, or external app.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "asset_job_handoff_prepare",
            "Prepare a local handoff in Geometry. Use workflow.revision from asset_job_get. Kind geometry materializes a sealed Geometry manifest for complete current inputs in the native photo package, without advancing the stage. Kind texture prepares current human-accepted separated shared props. Copies each eligible prop's sealed single-mesh FBX and its own original accepted color Front and optional accepted Side. Returns the managed project-relative directory, relative entry paths and waiting props. A successful repeat creates a new package. No Blender, uploads, external provider, approval or stage change.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "kind":{"type":"string","enum":["texture","geometry"]}}),
                &["projectId", "id", "expectedRevision", "kind"],
            ),
        ),
        tool(
            "asset_job_photos_recreate",
            "Recreate only the exact registered Geometry photo package if its entire managed directory is missing and the original input plan is still current. Checks the original receipt and exact bytes, never overwrites, registers new IDs, or changes the job. No external path.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                "operationId":{"type":"string","format":"uuid"}}),
                &["projectId","id","expectedRevision","operationId"]),
        ),
        tool(
            "asset_job_photos_read",
            "Verify the exact retained native Geometry photo export, not an arbitrary folder. Use workflow.revision from asset_job_get and an exact operationId from a saved export result (latest also appears in workflow.photoExport). Earlier operations remain outdated even if inputs match. In Assembly, reads of retained Geometry packages are historical only. Returns hashes, waiting slots and managed relative Geometry entries, never absolute paths or writes.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                    "operationId":{"type":"string","format":"uuid"}}),
                &["projectId", "id", "expectedRevision", "operationId"],
            ),
        ),
        tool(
            "asset_job_catalog_submit",
            "Save a pending catalog proposal. In Composition use workflow.revision from asset_job_get and optionally job.revision; existing catalog rules apply. In Composite Assembly supply both revisions, items:[], omit assumptions, and return every current instance ID with its existing masterItemId and explicit XYZ transform (rotation in radians, positive scale). Only changes to existing transforms are allowed; review the proposal in the native Assembly stage. Placement confidence requires evidence. Never accepts, advances stages or starts generation.",
            false,
            catalog_submit_schema(),
        ),
        tool(
            "asset_job_export",
            "Export the complete current Asset Studio Assembly as a new managed local folder. Use workflow.revision from asset_job_get. All retained original masters, even unplaced, get independent FBX files and optional GLBs (glb defaults false). Composite copies only its exact current human-accepted packed scene BLEND and the linked full-quality GLB when requested. A replacement Pending scene is not exported. Prop Set exports independent models without a scene or applying placements. Returns the generated project-relative directory and verified manifest; does not approve, open apps, upload or launch Unity.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0,"maximum":9007199254740991u64},
                "glb":{"type":"boolean","default":false}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "asset_job_validate",
            "Read verified local Asset Studio Assembly readiness with projectId and exact native job id, including every retained master, scene states and separate canExport/exportBlocker for the current delivery. For a native manual Prop job, supply assetId as before to verify its exact stored image, preview and populated Review hashes. No writes, Blender, uploads or approval.",
            true,
            asset_job_validate_schema(),
        ),
        tool(
            "artifact_list_versions",
            "List the retained Asset GLB family linked by explicit import receipts, or use mode character-stage to read the indexed versions of one exact Character production slot. Metadata only; never infers relatives from names or verifies bytes.",
            true,scoped_artifact_read_schema(false),
        ),
        tool(
            "artifact_get_manifest",
            "Verify one exact registered GLB or a mode character-stage slot version by SHA-256. With verifyOriginalSource for a native Asset only, also verifies the exact saved glTF baseline or supported FBX, OBJ or ZIP version source members. No unrelated link traversal, writes or arbitrary paths.",
            true,scoped_artifact_read_schema(true),
        ),
        tool(
            "review_list_versions",
            "List saved Review slots and the bounded archive of displaced accepted versions on one exact native card. Digests are recorded, not verified.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"}}),
                &["projectId", "id"],
            ),
        ),
        tool(
            "review_get_manifest",
            "Verify the bytes of one exact native Review slot or registered archived revision by project, card, slot and SHA-256. Returns metadata only; no GLB decoding, paths or mutation.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "slot":{"enum":["current","candidate","previous","archived"]},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId", "id", "slot", "expectedSha256"],
            ),
        ),
        tool(
            "guided_rig_handoff_prepare",
            "Prepare or reverify a managed local package for manual rigging from the exact Character rig-source FBX. Read guided_workflow_get rigHandoffPrepare. Returns project-relative files and a local receipt only; no upload, arbitrary destination, rigging or stage advance.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedFbxSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","expectedFbxSha256"],
            ),
        ),
        tool(
            "guided_handoff_export_directory",
            "Materialize the exact active mesh/segmentation handoff with mode early, reissue the already-registered Rig handoff, or copy verified texture groups to separate project-managed directories with mode texture-group or texture-groups. Use guided_handoff_inspect for verified texture arguments. Uses a prepared receipt, not a path. Never overwrites a partial or changed directory, advances the stage, runs Blender, or uploads.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"expectedReceiptSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "group":{"type":"string","minLength":1,"maxLength":48},
                "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "mode":{"enum":["early","texture-group","texture-groups"]}}),
                &["projectId","id","expectedRevision","expectedReceiptSha256"]),
        ),
        tool(
            "guided_rig_handoff_verify",
            "Verify the registered local Rig handoff receipt and FBX for one native character. Use guided_workflow_get for revision and receipt SHA-256. No provider, export folder or rig-quality checks; read only.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedReceiptSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedReceiptSha256",
                ],
            ),
        ),
        tool(
            "guided_rig_return_stage",
            "File one exact binary returned FBX for a current native Character manual handoff, from production-model-inbox/<filename>.fbx. Read guided_workflow_get rigReturnFiling. Verifies bytes and handoff, but does not replace a different filed FBX, restore, audit, run Blender, approve or advance.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedHandoffSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "relativePath":{"type":"string","maxLength":256},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","expectedHandoffSha256","relativePath","expectedSha256"],
            ),
        ),
        tool(
            "guided_validate",
            "Audit Receive rig or texture keep, or reopen the exact saved Texture, Weight or Final candidate read-only. Get pins in guided_workflow_get rigReturnAuditPrepare, textureKeepPrepare, savedTextureReaudit, savedWorkbenchReaudit, savedScopedWorkbenchReaudit, savedWeightReaudit or savedFinalReaudit. No approval, stage advance, visual certification or Unity.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "stepKey":{"enum":["receive-rig","texture-repair","weight-cleanup","finish"]},
                    "expectedMasterSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedFinalGlbSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedFinalAuditSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedWeightModelSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedWeightAuditSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedPreviewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "choice":{"enum":["keep","reaudit","reaudit-workbench","reaudit-scoped-workbench"]},
                    "operationId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedMaskRequestId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedTextureModelSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedTextureAuditSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedMapSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedTextureBaseSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedMappingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","stepKey"],
            ),
        ),
        tool(
            "guided_rig_return_verify",
            "Verify the current returned-rig FBX, restored BLEND, and audit tied to one saved handoff. Get the exact audit SHA from guided_workflow_get. Read only; does not run deformation checks.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedAuditSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedAuditSha256",
                ],
            ),
        ),
        tool(
            "guided_handoff_inspect",
            "Check the exact current early mesh handoff inputs, or inspect one exact texture group or all groups of the active partition and their current project-local packages. Get the revision and, for textures only, the group and partition SHA-256 from guided_workflow_get. Read only: does not check external delivery, create a package, or launch Blender.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "group":{"type":"string","maxLength":48},
                    "allGroups":{"type":"boolean","description":"True for the whole Stage 9 partition. Omit group when true."},
                    "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "guided_handoff_prepare",
            "Prepare or reverify one project-local texture reference package, or explicitly prepare all ready groups in the exact active partition. Use guided_workflow_get for the revision, group and partition SHA-256. Copies only saved FBX files and accepted paint references; no writes if initial batch preflight finds a blocker. No external destination, Blender, review, stage change or delivery.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "group":{"type":"string","minLength":1,"maxLength":48},
                    "allGroups":{"type":"boolean","description":"True for the whole verified partition. Omit group when true."},
                    "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","expectedPartitionSha256"],
            ),
        ),
        tool(
            "guided_handoff_archive_prepare",
            "Create or reverify the exact accepted Character handoff ZIP package from guided_handoff_inspect or guided_workflow_get. No input path, Blender, upload or workflow change.",
            false,
            {let mut shape=schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "mode":{"enum":["depth-archives","segmentation-archive","texture-archive","manual-rig-archive"]},
                    "group":{"type":"string","maxLength":48},"expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedReceiptSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","mode","expectedReceiptSha256"],
            );
            shape["oneOf"]=json!([
                {"properties":{"mode":{"enum":["depth-archives","segmentation-archive","manual-rig-archive"]}},"not":{"anyOf":[{"required":["group"]},{"required":["expectedPartitionSha256"]}]}},
                {"properties":{"mode":{"const":"texture-archive"}},"required":["group","expectedPartitionSha256"]}
            ]);shape },
        ),
        tool(
            "guided_components_list",
            "Read the saved native component inventory and current texture groups. Use guided_workflow_get for the exact project, character and revision. Filter by text, group or head/body and page compact metadata. Does not run Blender or change the workflow.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},"source":{"enum":["head","body"]},
                    "group":{"type":"string","maxLength":48},"query":{"type":"string","maxLength":160},
                    "offset":{"type":"integer","minimum":0,"maximum":10000},
                    "limit":{"type":"integer","minimum":1,"maximum":100}}),
                &["projectId", "id", "expectedRevision"],
            ),
        ),
        tool(
            "guided_asset_preview_status",
            "Verify the exact active native character BLEND and its existing GLB preview in Receive rig, Texture repair, or Weight cleanup. Use savedPreviewStatus from guided_workflow_get. Read only; does not launch Blender, verify the legacy conversion job, or check deformation.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId", "id", "expectedRevision", "artifactId"],
            ),
        ),
        tool(
            "guided_asset_preview_retry",
            "Recover a wholly missing rest-pose GLB for the current returned Character rig, active audited Texture repair, or separate unjoined Weight cleanup. Uses the saved audit and the original preview SHA-256; a differing export or existing corrupt file is refused. No stage or approval change.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedPreviewSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","artifactId","expectedPreviewSha256"]),
        ),
        tool(
            "guided_correction_submit",
            "Propose a distinct project-inbox image for one exact accepted native Texture reference. Retains original bytes and the correction note. Exact group, partition, source and revision required; no approval or stage advance.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                    "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "textureGroup":{"type":"string","maxLength":128},
                "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "slot":{"type":"string","maxLength":64},"expectedApprovedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "fileName":{"type":"string","maxLength":160},"expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "note":{"type":"string","minLength":1,"maxLength":2000}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","textureGroup",
                    "expectedPartitionSha256","slot","expectedApprovedSha256","fileName","expectedSha256","note"]),
        ),
        tool(
            "guided_context_get",
            "Read the native Source-note context (default) Reference Plan context, or a still-empty Color, Depth or Texture prompt slot with its exact current inputs. Prompt kinds require slotId; texture-prompt also requires groupId. Already-saved context only. Verifies the saved request and skill-closure hashes and reports whether a matching successful native Source, Color, Depth, or Texture acknowledgment was already recorded. Reports separately whether an unverified MCP caller acknowledgment was saved. Does not start Codex or return paths or prompt bodies. Other stages are not covered.",
            true,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"contextKind":{"type":"string","enum":["source-note","reference-plan","depth-prompt","color-prompt","texture-prompt"]},"slotId":{"type":"string","pattern":"^((reference|depth)-(head|body)-(front|back|left|right)|texture-reference-[0-9]{1,2}-(front|back))$"},"groupId":{"type":"string","minLength":1,"maxLength":128},"expectedSourceSha256s":{"type":"array",
                    "minItems":1,"maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s"]),
        ),
        tool(
            "guided_context_ack",
            "Record a caller acknowledgment for one exact saved Source, Reference Plan, Color, Depth, or Texture context. Requires the saved request SHA-256 and exact skill closure map returned by guided_context_get. Does not verify a provider response, start Codex, change the project, or move the workflow.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"contextKind":{"type":"string","enum":["source-note","reference-plan","depth-prompt","color-prompt","texture-prompt"]},"slotId":{"type":"string","pattern":"^((reference|depth)-(head|body)-(front|back|left|right)|texture-reference-[0-9]{1,2}-(front|back))$"},"groupId":{"type":"string","minLength":1,"maxLength":128},
                "acknowledgment":{"type":"object","additionalProperties":false,"required":["requestSha256","skillClosureSha256s"],"properties":{
                    "requestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "skillClosureSha256s":{"type":"object","maxProperties":24,"additionalProperties":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}},
                "expectedSourceSha256s":{"type":"array",
                    "minItems":1,"maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","acknowledgment"]),
        ),
        tool(
            "guided_session_binding_get",
            "Inspect only the app-owned saved Codex binding metadata for one exact Character revision and source set. Does not launch Codex, verify any account or backend thread, read conversation content, expose a path, or repair the binding.",
            true,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"expectedSourceSha256s":{"type":"array",
                    "maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s"]),
        ),
        tool(
            "guided_session_binding_repair",
            "Open Source for one exact pending first-send in the opted-in native Characters window. Pass the current navigationTarget, Character revision and artwork pins. Only offers recovery in the app; the user must choose Verify without resending. Never starts Codex, sends a note, changes a project, or accepts a proposed session ID.",
            false,
            schema(json!({"projectId":{"type":"string","maxLength":96},"characterId":{"type":"string","pattern":"^character-[A-Za-z0-9]{6}$"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedSourceSha256s":{"type":"array","maxItems":40,"items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "commandId":{"type":"string","format":"uuid"},
                "navigationTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","screen","screenProof"],
                    "properties":{"projectId":{"type":"string","maxLength":96},
                        "windowInstance":{"type":"string","format":"uuid"},
                        "screen":{"type":"string","const":"characters"},
                        "screenProof":{"type":"string","format":"uuid"}}}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","commandId","navigationTarget"]),
        ),
        tool(
            "guided_material_audit",
            "Read saved native Texture repair evidence for the exact active BLEND. Reports the recorded Base Color/Normal slot scan and any independently saved texture-repair audit. Does not cover the legacy derived-preview report, diagnose visual quality, or run Blender.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId", "id", "expectedRevision", "artifactId"],
            ),
        ),
        tool(
            "model_workbench_get_context",
            "Read the exact managed native Character texture source or, with mode asset-module, the approved Geometry Module for an exact job and item. Source verification only; not a live preview, Blender operation or review decision.",
            true,
            {
                let mut shape=schema(json!({
                    "projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "mode":{"type":"string","enum":["asset-module"]},
                    "assetJobId":{"type":"string","maxLength":160},
                    "assetItemId":{"type":"string","format":"uuid"}
                }), &["projectId","expectedRevision"]);
                shape["oneOf"]=json!([
                    {"required":["id","artifactId"],"not":{"anyOf":[{"required":["mode"]},{"required":["assetJobId"]},{"required":["assetItemId"]}]}},
                    {"required":["mode","assetJobId","assetItemId"],"not":{"required":["id"]}}
                ]);
                shape
            },
        ),
        tool(
            "model_workbench_asset_preview_retry",
            "Restore only the missing exact registered Shared Prop material proxy. Requires the active approved original GLB and saved preview SHA-256; never overwrites, edits or approves geometry.",
            false,
            material_preview_request_schema(),
        ),
        tool(
            "model_workbench_asset_preview_status",
            "Verify the exact active accepted Module GLB or inspect the exact saved Shared Prop material preview with source and expectedPreviewSha256 from its accepted material record. A verified missing Shared Prop preview can be retried separately. No window, file write or Blender.",
            true,
            asset_workbench_preview_status_schema(),
        ),
        tool(
            "model_workbench_prepare_request",
            "For a Character in Texture repair, save one exact local inspection or texture brief with pinned source and color references (projectId, id, expectedRevision, artifactId). For an approved Asset Studio Module use assetJobId and assetItemId for an ephemeral inspection/geometry brief. Neither starts Blender, sends an agent request or approves a model.",
            false,
            {
                let mut shape=schema(json!({
                    "projectId":{"type":"string","maxLength":96},
                    "id":{"type":"string","maxLength":96},
                    "assetJobId":{"type":"string","maxLength":160},
                    "assetItemId":{"type":"string","format":"uuid"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "purpose":{"enum":["geometry","inspection","textures"]},
                    "note":{"type":"string","maxLength":4000}
                }), &["projectId","expectedRevision","artifactId","purpose"]);
                shape["oneOf"]=json!([
                    {"required":["id"],"properties":{"purpose":{"enum":["inspection","textures"]}},
                        "not":{"anyOf":[{"required":["assetJobId"]},{"required":["assetItemId"]}]}},
                    {"required":["assetJobId","assetItemId"],"properties":{"purpose":{"enum":["geometry","inspection"]},
                        "note":{"maxLength":2000}},"not":{"required":["id"]}}
                ]);
                shape
            },
        ),
        tool(
            "operation_begin",
            "Start or resume the source-preserving native Character Texture Workbench operation for exact approved source and mesh targets. Returns the real checkpoint and editable working copy. Does not run Blender, submit, or approve. Other legacy operation modes are not exposed.",
            false,
            schema(json!({"mode":{"enum":["character-texture"]},"projectId":{"type":"string"},
                "id":{"type":"string"},"expectedRevision":{"type":"integer","minimum":0},
                "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "note":{"type":"string","minLength":1,"maxLength":4000},
                "targetObjects":{"type":"array","minItems":1,"maxItems":128,"uniqueItems":true,
                    "items":{"type":"string","minLength":1,"maxLength":255}}}),
                &["mode","projectId","id","expectedRevision","artifactId","expectedSourceHash","note","targetObjects"]),
        ),
        tool(
            "operation_finish",
            "Audit the exact saved native Character Texture Workbench operation and file only a verified Pending candidate. An operation cannot claim success from an agent report. No path, external input, approval, stage advance or original change.",
            false,
            schema(json!({"mode":{"enum":["character-texture"]},"action":{"enum":["submit-for-review"]},
                "projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "operationId":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["mode","action","projectId","id","expectedRevision","operationId"]),
        ),
        tool(
            "model_workbench_asset_material_submit",
            "Audit one managed Base Color or Normal edit and stage its exact shared-prop material patch as Pending for native manual review. Requires the active accepted parent, exact operation, manifest and saved working BLEND hashes. Does not accept, replace the active material, change geometry or advance the workflow.",
            false,
            schema(json!({
                "source":{"type":"object","additionalProperties":false,"required":["projectId","assetJobId","assetItemId",
                    "expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"],
                    "properties":{"projectId":{"type":"string"},"assetJobId":{"type":"string"},"assetItemId":{"type":"string","format":"uuid"},
                        "expectedRevision":{"type":"integer","minimum":0},"artifactId":{"type":"string","format":"uuid"},
                        "expectedCandidateId":{"type":"string","format":"uuid"},"expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}}},
                "operationId":{"type":"string","format":"uuid"},"manifestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},"channel":{"enum":["base-color","normal"]}
            }), &["source","operationId","manifestSha256","workingSha256","channel"]),
        ),
        tool(
            "model_workbench_asset_material_open_blender",
            "Show native confirmation for the exact managed shared-prop material working copy in live Asset Studio Geometry. The user must click Open in Blender; the request itself never starts the editor.",
            false,
            schema(json!({
                "projectId":{"type":"string","maxLength":96},"commandId":{"type":"string","format":"uuid"},
                "moduleGeometryTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","proof","jobId","revision"],
                    "properties":{"projectId":{"type":"string","maxLength":96},"windowInstance":{"type":"string","format":"uuid"},
                        "proof":{"type":"string","format":"uuid"},"jobId":{"type":"string","maxLength":160},
                        "revision":{"type":"integer","minimum":0}}},
                "material":{"type":"object","additionalProperties":false,
                    "required":["source","operationId","manifestSha256","workingSha256"],
                    "properties":{"operationId":{"type":"string","format":"uuid"},"manifestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "source":{"type":"object","additionalProperties":false,"required":["projectId","assetJobId",
                            "assetItemId","expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"],
                            "properties":{"projectId":{"type":"string","maxLength":96},"assetJobId":{"type":"string","maxLength":160},
                                "assetItemId":{"type":"string","format":"uuid"},"expectedRevision":{"type":"integer","minimum":0},
                                "artifactId":{"type":"string","format":"uuid"},"expectedCandidateId":{"type":"string","format":"uuid"},
                                "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}}}
            }), &["projectId","commandId","moduleGeometryTarget","material"]),
        ),
        tool(
            "model_workbench_asset_material_audit",
            "Audit one Base Color or Normal change in a managed Asset Studio material working BLEND. Requires the active accepted source and exact operation, manifest and saved working BLEND hashes. Runs Blender on private snapshots and verifies a protected GLB patch in memory; it does not stage a candidate or change approval.",
            false,
            schema(json!({
                "source":{"type":"object","additionalProperties":false,"required":["projectId","assetJobId","assetItemId",
                    "expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"],
                    "properties":{"projectId":{"type":"string"},"assetJobId":{"type":"string"},"assetItemId":{"type":"string","format":"uuid"},
                        "expectedRevision":{"type":"integer","minimum":0},"artifactId":{"type":"string","format":"uuid"},
                        "expectedCandidateId":{"type":"string","format":"uuid"},"expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}}},
                "operationId":{"type":"string","format":"uuid"},"manifestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},"channel":{"enum":["base-color","normal"]}
            }), &["source","operationId","manifestSha256","workingSha256","channel"]),
        ),
        tool(
            "model_workbench_asset_material_begin",
            "Prepare a managed Asset Studio material working BLEND from the exact active approved shared-prop GLB and a named material on the checked meshes. Read model_workbench_asset_material_context. Starts only a local background Blender baseline check; no arbitrary path, editor launch or candidate approval.",
            false,
            schema(json!({
                "source":{"type":"object","additionalProperties":false,"required":["projectId","assetJobId","assetItemId",
                    "expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"],
                    "properties":{"projectId":{"type":"string"},"assetJobId":{"type":"string"},
                        "assetItemId":{"type":"string","format":"uuid"},"expectedRevision":{"type":"integer","minimum":0},
                        "artifactId":{"type":"string","format":"uuid"},"expectedCandidateId":{"type":"string","format":"uuid"},
                        "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}}},
                "target":{"type":"object","additionalProperties":false,"required":["index","name","objects"],
                    "properties":{"index":{"type":"integer","minimum":0},"name":{"type":"string","minLength":1,"maxLength":255},
                        "objects":{"type":"array","minItems":1,"maxItems":128,"uniqueItems":true,
                            "items":{"type":"string","minLength":1,"maxLength":255}}}},
                "note":{"type":"string","minLength":1,"maxLength":2000}
            }), &["source","target","note"]),
        ),
        tool(
            "model_workbench_asset_material_context",
            "Read the exact active accepted shared-prop material source in Asset Studio Geometry. Verifies the registered original GLB, current custody and accepted review evidence; never returns the reduced proxy as an editing source or starts Blender.",
            true,
            schema(json!({
                "projectId":{"type":"string"},"assetJobId":{"type":"string"},"assetItemId":{"type":"string","format":"uuid"},
                "expectedRevision":{"type":"integer","minimum":0},"artifactId":{"type":"string","format":"uuid"},
                "expectedCandidateId":{"type":"string","format":"uuid"},
                "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"}
            }), &["projectId","assetJobId","assetItemId","expectedRevision","artifactId","expectedCandidateId","expectedSourceHash"]),
        ),
        tool(
            "model_workbench_asset_begin",
            "Prepare a managed position-only Module editing operation from the exact approved Asset Studio Geometry candidate and mesh listed by model_workbench_get_context. Runs Blender only in background for the verified baseline, no arbitrary destination, editor launch, candidate submission or stage change.",
            false,
            schema(json!({
                "projectId":{"type":"string"},"assetJobId":{"type":"string"},"assetItemId":{"type":"string","format":"uuid"},
                "expectedRevision":{"type":"integer","minimum":0},"artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedCandidateId":{"type":"string","format":"uuid"},
                "target":{"type":"object","additionalProperties":false,"required":["node","name"],
                    "properties":{"node":{"type":"integer","minimum":0},"name":{"type":"string","minLength":1,"maxLength":255}}},
                "note":{"type":"string","minLength":1,"maxLength":2000}
            }), &["projectId","assetJobId","assetItemId","expectedRevision","artifactId","expectedCandidateId","target","note"]),
        ),
        tool(
            "model_workbench_asset_open_blender",
            "Open the exact managed Asset Module operation in the live Geometry Workbench for native confirmation. Supply the live moduleGeometryTarget and exact candidate, operation, manifest and working SHA-256. An explicit native click is required to launch Blender; this call cannot run a caller path.",
            false,
            schema(json!({
                "projectId":{"type":"string"},"commandId":{"type":"string","format":"uuid"},
                "assetItemId":{"type":"string","format":"uuid"},"artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedCandidateId":{"type":"string","format":"uuid"},"operationId":{"type":"string","format":"uuid"},
                "manifestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "moduleGeometryTarget":{"type":"object","additionalProperties":false,
                    "required":["projectId","windowInstance","proof","jobId","revision"],
                    "properties":{"projectId":{"type":"string"},"windowInstance":{"type":"string","format":"uuid"},
                        "proof":{"type":"string","format":"uuid"},"jobId":{"type":"string"},
                        "revision":{"type":"integer","minimum":0}}}
            }), &["projectId","commandId","assetItemId","artifactId","expectedCandidateId","operationId",
                "manifestSha256","workingSha256","moduleGeometryTarget"]),
        ),
        tool(
            "model_workbench_asset_submit",
            "Audit working.blend for a managed position-only Module operation created by model_workbench_asset_begin. Supply exact accepted source pins, saved manifest and SHA-256 of the edited BLEND. A verified result is staged for manual review only; no path, approval or stage change.",
            false,
            schema(json!({
                "projectId":{"type":"string"},"assetJobId":{"type":"string"},"assetItemId":{"type":"string","format":"uuid"},
                "expectedRevision":{"type":"integer","minimum":0},"artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedCandidateId":{"type":"string","format":"uuid"},"operationId":{"type":"string","format":"uuid"},
                "manifestSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}
            }), &["projectId","assetJobId","assetItemId","expectedRevision","artifactId","expectedCandidateId",
                "operationId","manifestSha256","workingSha256"]),
        ),
        tool(
            "model_workbench_begin_correction",
            "Prepare a separate local BLEND checkpoint and working copy for exact character texture targets. Use model_workbench_get_context for the active model. Files are relative to this project. Does not run Blender, submit, replace, or approve. Optionally pin an exact saved masked request; the resulting operation requires decoded protected-pixel and alpha checks before review.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedSourceHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "purpose":{"enum":["textures"]},"note":{"type":"string","minLength":1,"maxLength":4000},
                    "maskedRequestId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "targetObjects":{"type":"array","minItems":1,"maxItems":128,"uniqueItems":true,
                                     "items":{"type":"string","minLength":1,"maxLength":255}}}),
                &[
                    "projectId",
                    "id",
                    "expectedRevision",
                    "artifactId",
                    "expectedSourceHash",
                    "purpose",
                    "note",
                    "targetObjects",
                ],
            ),
        ),
        tool(
            "model_workbench_open_blender",
            "Ask the exact live Character Texture repair window to show a confirmation for its verified managed editing copy. Use editorOpenTarget from ui_get_context, the saved operationId and its exact working BLEND SHA-256. This request does not start Blender, accept an arbitrary path, or edit/approve a model.",
            false,
            schema(json!({
                "projectId":{"type":"string"},"commandId":{"type":"string","format":"uuid"},
                "operationId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "workingSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "editorOpenTarget":{"type":"object","additionalProperties":false,
                  "required":["projectId","windowInstance","characterId","cardGeneration","revision","sourceSha256","proof"],
                  "properties":{"projectId":{"type":"string","maxLength":96},"windowInstance":{"type":"string","format":"uuid"},
                  "characterId":{"type":"string","maxLength":96},"cardGeneration":{"type":"integer","minimum":0},
                  "revision":{"type":"integer","minimum":0},"sourceSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                  "proof":{"type":"string","format":"uuid"}}}
            }),&["projectId","commandId","operationId","workingSha256","editorOpenTarget"]),
        ),
        tool(
            "model_workbench_character_open",
            "Ask the exact live Character Texture repair window to show a confirmation for its verified read-only 3D Workbench source. Use editorOpenTarget from ui_get_context, the matching Character id and exact artifact SHA-256. No arbitrary paths or automatic Blender launch. A native click is required to inspect.",
            false,
            schema(json!({
                "projectId":{"type":"string"},"commandId":{"type":"string","format":"uuid"},
                "characterId":{"type":"string","maxLength":96},
                "artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "editorOpenTarget":{"type":"object","additionalProperties":false,
                  "required":["projectId","windowInstance","characterId","cardGeneration","revision","sourceSha256","proof"],
                  "properties":{"projectId":{"type":"string","maxLength":96},"windowInstance":{"type":"string","format":"uuid"},
                  "characterId":{"type":"string","maxLength":96},"cardGeneration":{"type":"integer","minimum":0},
                  "revision":{"type":"integer","minimum":0},"sourceSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                  "proof":{"type":"string","format":"uuid"}}}
            }),&["projectId","commandId","characterId","artifactId","editorOpenTarget"]),
        ),
        tool(
            "model_workbench_submit_correction",
            "Audit the saved working.blend of one exact Character texture Workbench operation from model_workbench_begin_correction. Supply the original operationId and revision. Local Blender may stage one Pending candidate only; it cannot approve, advance, edit the original, or accept a path.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "operationId":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","id","expectedRevision","operationId"],
            ),
        ),
        tool(
            "guided_surface_run",
            "Use local Blender for exact Character inventory, partition, textured assembly, mesh-only rig source, or material restoration on the already filed FBX. Read matching pins in guided_workflow_get. Only rig-source records the next native handoff stage after manual fit approval; no approval, external paths, upload or rigging. Material restoration does not audit or approve.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "mode":{"enum":["inventory","prepare-groups","assemble-returns","rig-source","restore-rig-materials"]},
                    "expectedRigReturnSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedHandoffSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedFitSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "expectedReturns":{"type":"array","minItems":1,"maxItems":48,"items":schema(json!({"group":{"type":"string","maxLength":48},"sha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}), &["group","sha256"])},
                    "expectedSegmented":schema(json!({"head":{"type":"string","pattern":"^[a-f0-9]{64}$"},"body":{"type":"string","pattern":"^[a-f0-9]{64}$"} }), &["head","body"]),
                    "expectedInventorySha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "assignments":{"type":"array","minItems":1,"maxItems":8192,"items":schema(json!({"componentId":{"type":"string","pattern":"^[a-f0-9]{24}$"},"group":{"type":"string","maxLength":48}}), &["componentId","group"])},
                    "groupDefinitions":{"type":"array","maxItems":48,"items":schema(json!({"key":{"type":"string","maxLength":48},"name":{"type":"string","minLength":1,"maxLength":120}}), &["key","name"])}
                }),
                &["projectId","id","expectedRevision","mode"],
            ),
        ),
        tool(
            "guided_head_fit_run",
            "Use local Blender to stage a head-placement candidate from the exact already accepted textured Character assembly. Get current arguments from guided_workflow_get headFitPrepare; supply translation, XYZ rotation in degrees and uniform scale explicitly. Does not accept the fit or advance to rigging.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedAssemblySha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "translation":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-10000,"maximum":10000}},
                    "rotationDegrees":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-360,"maximum":360}},
                    "scale":{"type":"number","minimum":0.01,"maximum":100}}),
                &["projectId","id","expectedRevision","expectedAssemblySha256","translation","rotationDegrees","scale"],
            ),
        ),
        tool(
            "blender_weight_repair",
            "Set explicit selected rows of the exact active Character Weight cleanup BLEND. Requires pinned topology and a bounded group allowlist. Verifies all untouched rows, rig and materials on reopen. Stages Pending only, without approval or deformation certification.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"targetSha":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "object":{"type":"string","maxLength":160},"targetVertexCount":{"type":"integer","minimum":1,"maximum":2000000},
                "topologySha":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "allowedGroups":{"type":"array","minItems":1,"maxItems":128,"items":{"type":"string","maxLength":160}},
                "rows":{"type":"array","minItems":1,"maxItems":512,"items":schema(json!({
                    "vertex":{"type":"integer","minimum":0},"weights":{"type":"object","minProperties":1,
                    "maxProperties":4,"additionalProperties":{"type":"number","exclusiveMinimum":0,"maximum":1}}}),
                    &["vertex","weights"])}
                }),
                &["projectId","characterId","expectedRevision","targetSha","object","targetVertexCount","topologySha","allowedGroups","rows"]),
        ),
        tool(
            "blender_weight_transfer",
            "Stage a guarded weight-transfer Candidate at exact Character Weight cleanup. The distinct donor is the exact retained native returned rig, not an arbitrary file; require named meshes, pinned target topology, explicit vertices/groups and bounded distance. Independently reopens and verifies the candidate. No approval, stage advance, or deformation-quality claim.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"targetSha":{"type":"string"},
                "donorSha":{"type":"string"},"targetObject":{"type":"string"},"donorObject":{"type":"string"},
                "targetVertexCount":{"type":"integer"},"topologySha":{"type":"string"},
                "groups":{"type":"array","minItems":1,"maxItems":128,"items":schema(json!({"donorGroup":{"type":"string"},"targetGroup":{"type":"string"}}),&["donorGroup","targetGroup"])},
                "selection":{"type":"array","minItems":1,"maxItems":512,"items":schema(json!({"vertex":{"type":"integer"},"allowGroups":{"type":"array","minItems":1,"maxItems":16,"items":{"type":"string"}}}),&["vertex","allowGroups"])},
                "maximumDistance":{"type":"number","exclusiveMinimum":0,"maximum":10}}),
                &["projectId","characterId","expectedRevision","targetSha","donorSha","targetObject","donorObject","targetVertexCount","topologySha","groups","selection","maximumDistance"]),
        ),
        tool(
            "guided_weight_prepare",
            "Use local Blender to prepare the native Character Weight cleanup candidate from the exact already approved texture master. Get pins in guided_workflow_get weightPrepare and explicitly choose keep or cap. Keep verifies existing compliant weights; cap edits only the candidate to at most four influences. No approval, stage advance, visual deformation certification or Unity.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedTextureMasterSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "choice":{"enum":["keep","cap"]}}),
                &["projectId","id","expectedRevision","expectedTextureMasterSha256","choice"],
            ),
        ),
        tool(
            "guided_export_prepare",
            "Use local Blender to prepare the final native Character GLB candidate from the exact approved weight master. Get the arguments from guided_workflow_get finalExportPrepare. Final export stage only, with no existing final candidate. Does not approve, advance, write a user delivery folder, or run Unity.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedMasterSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &[
                    "projectId",
                    "id",
                    "expectedRevision",
                    "expectedMasterSha256",
                ],
            ),
        ),
        tool(
            "guided_color_view_stage",
            "Store one verified image from production-image-inbox in an empty native color view slot. Read guided_workflow_get for the revision, source digest list, and slot. Does not replace, approve or advance.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                        "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "slot":{"type":"string","maxLength":40},
                    "fileName":{"type":"string","maxLength":160},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "reconstructionNote":{"type":"string","maxLength":400,"description":"Optional assumed detail on a Color candidate only; does not approve it."}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedSourceSha256s",
                    "slot",
                    "fileName",
                    "expectedSha256",
                ],
            ),
        ),
        tool(
            "guided_color_view_revise",
            "Store one distinct revision of an exact pending Color view at the active Views stage, only before its matching Depth is assigned. Use guided_workflow_get.colorViewRevision. Keeps the previous image and other pairs; no approval or stage advance.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                    "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "slot":{"type":"string","maxLength":40},
                "expectedCurrentVersion":{"type":"integer","minimum":0,"maximum":7},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "fileName":{"type":"string","maxLength":160},
                "reconstructionNote":{"type":"string","minLength":1,"maxLength":400},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","slot",
                    "expectedCurrentVersion","expectedCurrentSha256","fileName","expectedSha256"]),
        ),
        tool(
            "guided_depth_view_revise",
            "Store one distinct revision of an exact pending Depth view and its unchanged paired Color. Preserves prior image and an optional correction note; no approval or progression.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                    "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "slot":{"type":"string","maxLength":40},
                "expectedCurrentVersion":{"type":"integer","minimum":0,"maximum":7},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedColorVersion":{"type":"integer","minimum":0,"maximum":7},
                "expectedColorSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "note":{"type":"string","minLength":1,"maxLength":2000},
                "fileName":{"type":"string","maxLength":160},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","slot",
                    "expectedCurrentVersion","expectedCurrentSha256","expectedColorVersion","expectedColorSha256","fileName","expectedSha256"]),
        ),
        tool(
            "guided_view_batch_stage",
            "Store 1–8 verified color/depth images from production-image-inbox in exact active views slots. Use both revision pins from guided_workflow_get.colorViewRevision to replace pending Color only before Depth exists for the slot; a first matching Depth may be provided in the same batch. A pending Depth revision requires its exact current and paired Color pins; it does not change its Color. No approval or advance.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                        "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "idempotencyKey":{"type":"string","pattern":"^[A-Za-z0-9_.-]{1,96}$"},
                    "views":{"type":"array","minItems":1,"maxItems":crate::production::VIEW_BATCH_ITEMS,"items":schema(
                        json!({"slot":{"type":"string","maxLength":40},"fileName":{"type":"string","maxLength":160},
                        "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "expectedCurrentVersion":{"type":"integer","minimum":0,"maximum":7},
                        "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "expectedColorVersion":{"type":"integer","minimum":0,"maximum":7},
                        "expectedColorSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "correctionNote":{"type":"string","minLength":1,"maxLength":2000,"description":"Optional correction note on an explicitly pinned pending Depth revision only."},
                        "reconstructionNote":{"type":"string","maxLength":400,"description":"Optional assumed detail on a Color candidate only; does not approve it."}}),
                        &["slot","fileName","expectedSha256"])}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedSourceSha256s",
                    "views",
                ],
            ),
        ),
        tool(
            "guided_view_history_list",
            "List verified older Color/Depth versions in one exact active view slot. Reports exact Color pairing and any note belonging to a saved version. A current noted version is returned separately as currentColorRevision or currentDepthRevision. No changes.",
            true, appearance_view_history_schema(false),
        ),
        tool(
            "guided_view_history_restore",
            "Restore one exact earlier Color or Depth as pending. Depth requires the exact current paired Color version and SHA-256 and must match its original parent. A restored Color gets a new version and dependent Depth must be re-imported even if the Color bytes match a previous version. No approval or stage advance.",
            false, appearance_view_history_schema(true),
        ),
        tool(
            "guided_texture_reference_history_list",
            "List verified earlier images for one exact active Texture Reference group and direction. Returns hashes and version IDs only. No lock files, approval or stage advance.",
            true,
            texture_reference_history_schema(false),
        ),
        tool(
            "guided_texture_reference_history_restore",
            "Restore one exact listed Texture Reference version to that same group and direction as pending. Pass its version, hash and history lineage. Does not approve or advance.",
            false,
            texture_reference_history_schema(true),
        ),
        tool(
            "guided_texture_reference_batch_stage",
            "Stage two to eight pending Texture Reference images together for exact active Front/Back slots. Each image needs the exact lineage and inbox SHA-256. For an occupied pending slot supply both version pins from Texture reference history. Accepted images are excluded; no generation, approval, or progression.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                    "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "idempotencyKey":{"type":"string","pattern":"^[A-Za-z0-9_.-]{1,96}$"},
                "images":{"type":"array","minItems":2,"maxItems":crate::production::VIEW_BATCH_ITEMS,
                    "items":schema(json!({"groupId":{"type":"string","minLength":1,"maxLength":128},
                        "slot":{"type":"string","pattern":"^texture-reference-[0-9]{1,2}-(front|back)$"},
                        "expectedLineageHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},"fileName":{"type":"string","maxLength":160},
                        "expectedCurrentVersion":{"type":"integer","minimum":0,"maximum":7},
                        "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                        "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                        &["groupId","slot","expectedLineageHash","fileName","expectedSha256"])}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","images"]),
        ),
        tool(
            "guided_texture_reference_image_stage",
            "Store one checked image from the project inbox for an empty Front or Back slot of the exact texture group. Use lineageHash from guided_manual_image_prompts_context for purpose texture-reference. To revise an exact pending reference, use both pendingRevision pins and lineageHash from guided_texture_reference_history_list. No accepted replacement, approval, generation or stage advance.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                    "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                "groupId":{"type":"string","minLength":1,"maxLength":128},
                "slot":{"type":"string","pattern":"^texture-reference-[0-9]{1,2}-(front|back)$"},
                "expectedLineageHash":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedCurrentVersion":{"type":"integer","minimum":0,"maximum":7},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "fileName":{"type":"string","maxLength":160},"expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId","characterId","expectedRevision","expectedSourceSha256s","groupId",
                    "slot","expectedLineageHash","fileName","expectedSha256"]),
        ),
        tool(
            "guided_manual_image_prompts_context",
            "Read exact native color, depth, or texture reference prompt metadata and saved text. Texture reference purpose requires an exact groupId. No generation or external services.",
            true,
            manual_view_prompt_schema(false),
        ),
        tool(
            "guided_manual_image_prompts_save",
            "Save plain text for one to eight exact empty active native image slots. Use the lineage from guided_manual_image_prompts_context and pass its groupId for texture prompts. Preserves already-saved text and reports each supplied slot. No generation, approval or progression.",
            false,
            manual_view_prompt_schema(true),
        ),
        tool(
            "guided_candidates_list",
            "Read immutable candidate history for one exact active native manual mesh slot, scoped to project, card, workflow revision and source. No file paths; not the Model Review archive or legacy ID format.",
            true,
            mesh_candidate_history_schema(false),
        ),
        tool(
            "guided_candidate_restore",
            "Return one exact prior native manual mesh version to the same active slot as pending. Supply candidateId and hash from guided_candidates_list. One immutable revision, no approval or stage advance. A retry only replays against the unchanged immediate result.",
            false,
            mesh_candidate_history_schema(true),
        ),
        tool(
            "guided_mesh_slot_stage",
            "Assign one exact local GLB, static binary FBX, or loose OBJ or glTF with pinned sidecars to one explicitly chosen empty active head/body mesh slot in this project, including an explicitly rejected slot. Read guided_workflow_get for eligible slots and scope. No replacement, approval, progression or Tripo connection.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                        "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "slot":{"enum":["mesh-head","mesh-body","segmented-head","segmented-body"]},
                    "relativePath":{"type":"string","maxLength":183,"description":"Scoped path production-model-inbox/<filename>.glb, .fbx, .obj or .gltf (original file SHA-256)"},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "objManifest":{"type":"object","minProperties":1,"maxProperties":32,
                        "description":"Exact OBJ basename and referenced sidecar paths relative to the inbox, mapped to SHA-256. OBJ only.",
                        "additionalProperties":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "gltfManifest":{"type":"object","minProperties":1,"maxProperties":32,
                        "description":"Exact glTF basename and referenced local BIN and image paths relative to the inbox, mapped to SHA-256. glTF only.",
                        "additionalProperties":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedSourceSha256s",
                    "slot",
                    "relativePath",
                    "expectedSha256",
                ],
            ),
        ),
        tool(
            "guided_texture_return_stage",
            "Stage one self-contained GLB with embedded Base Color in the exact current character texture group. Read textureReturnStaging from guided_workflow_get for group, partition and revision. Current pending or accepted returns are never replaced. No assembly, review, progression or provider connection.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "group":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},
                    "relativePath":{"type":"string","maxLength":183,"description":"Scoped path production-model-inbox/<filename>.glb"},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &[
                    "projectId",
                    "characterId",
                    "expectedRevision",
                    "expectedPartitionSha256",
                    "group",
                    "relativePath",
                    "expectedSha256",
                ],
            ),
        ),
        tool(
            "guided_texture_return_batch_stage",
            "Stage two to eight exact pending texture-group GLBs together at Character Assembly and head fit. Read textureReturnStaging for group, partition and revision. No overwrite, approval, Blender or stage advance.",
            false,
            schema(json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},
                "expectedPartitionSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "idempotencyKey":{"type":"string","pattern":"^[A-Za-z0-9_.-]{1,96}$"},
                "returns":{"type":"array","minItems":2,"maxItems":8,"items":schema(json!({
                    "group":{"type":"string","pattern":"^[a-z][a-z0-9_]{0,47}$"},
                    "relativePath":{"type":"string","maxLength":183},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}
                }),&["group","relativePath","expectedSha256"])}}),
                &["projectId","characterId","expectedRevision","expectedPartitionSha256","returns"]),
        ),
        tool(
            "guided_mesh_pair_stage",
            "Store two distinct self-contained GLBs or static binary FBXs (including mixed pairs), or loose OBJs with exact manifests in any of those pairings; loose glTF may pair with GLB, glTF, loose OBJ or static binary FBX. Sources are from production-model-inbox, one for head and one for body, in empty slots of the explicitly selected active receive-mesh or receive-segments stage. No approval or progression.",
            false,
            {
                let input = schema(
                    json!({"fileName":{"type":"string","maxLength":160},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                    "objManifest":{"type":"object","minProperties":1,"maxProperties":32,
                        "description":"Only for a loose OBJ, complete relative source and sidecar paths mapped to SHA-256.",
                        "additionalProperties":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "gltfManifest":{"type":"object","minProperties":1,"maxProperties":32,
                        "description":"Only for a loose glTF, complete relative JSON, BIN and image paths mapped to SHA-256.",
                        "additionalProperties":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}),
                    &["fileName", "expectedSha256"],
                );
                schema(
                    json!({"projectId":{"type":"string"},"characterId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "expectedSourceSha256s":{"type":"array","minItems":1,"maxItems":40,
                        "items":{"type":"string","pattern":"^[a-f0-9]{64}$"}},
                    "idempotencyKey":{"type":"string","pattern":"^[A-Za-z0-9_.-]{1,96}$","description":"Optional exact replay after response loss while the published route revision is still current."},
                    "expectedStage":{"enum":["receive-mesh","receive-segments"],"description":"Defaults to receive-mesh. Required for a segmented pair."},
                    "head":input,"body":input}),
                    &[
                        "projectId",
                        "characterId",
                        "expectedRevision",
                        "expectedSourceSha256s",
                        "head",
                        "body",
                    ],
                )
            },
        ),
        tool(
            "guided_mesh_zip_list",
            "List safe GLB or FBX entries from this exact staged ZIP for empty initial or segmented mesh slots. Verifies the archive digest; optionally hash and check CRC for two exact named entries without saving them.",
            true,
            mesh_zip_schema(false),
        ),
        tool(
            "guided_mesh_zip_stage",
            "Stage exact head and body self-contained GLB or static binary FBX entries from one checksum-bound ZIP in explicitly scoped empty initial or segmented mesh slots, with no extraction to disk or approval.",
            false,
            mesh_zip_schema(true),
        ),
        tool(
            "asset_register",
            "Register one checksum-pinned GLB, binary FBX, OBJ or glTF with exact pinned sidecars, or single-model ZIP from this project's production-model-inbox as a new Prop or Modular Asset. The baseline is not approved for export. Replay returns the original card; active selection stays unchanged.",
            false,
            schema(json!({"projectId":{"type":"string"},"relativePath":{"type":"string"},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "kind":{"enum":["prop","modular"]},"name":{"type":"string","minLength":1,"maxLength":64},
                "expectedSidecars":{"type":"array","maxItems":31,
                    "description":"Required for loose OBJ and glTF, empty if none; paths relative to the source folder.",
                    "items":{"type":"object","additionalProperties":false,"required":["relativePath","expectedSha256"],
                    "properties":{"relativePath":{"type":"string","minLength":1,"maxLength":160},
                    "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}}},
                "idempotencyKey":{"type":"string","minLength":8,"maxLength":160}}),
                &["projectId","relativePath","expectedSha256","kind","idempotencyKey"]),
        ),
        tool(
            "guided_rigged_join_prepare",
            "Prepare a local Blender 5.3 joined Character inspection preview before weight cleanup. Use the exact approved texture BLEND, current workflow revision and full source mesh name set. Separate editable BLEND, GLB and audit, no approval or stage advance; weight cleanup still uses its existing master.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedRevision":{"type":"integer","minimum":0},"expectedTextureSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "objects":{"type":"array","minItems":2,"maxItems":16,"uniqueItems":true,
                    "items":{"type":"string","minLength":1,"maxLength":60}}}),
                &["projectId","id","expectedRevision","expectedTextureSha256","objects"]),
        ),
        tool(
            "blender_assembly_join",
            "Run a verified local Blender 5.3 static join for an exact approved Assets Current GLB. Name every separate static mesh explicitly and in join order; the result is a separate GLB Candidate, editable BLEND and proof. No rigged joins, paths, approval or provider.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "objects":{"type":"array","minItems":2,"maxItems":16,"uniqueItems":true,
                    "items":{"type":"string","minLength":1,"maxLength":60}}}),
                &["projectId","id","expectedCurrentSha256","objects"]),
        ),
        tool(
            "blender_assembly_transform",
            "Stage a separate native Candidate by changing only the local TRS of exact named leaf mesh nodes on one exact registered Current static Asset GLB. Does not run Blender or alter the binary mesh/material payload. No rig, animation, matrices or parent move; the user still reviews and accepts.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "transforms":{"type":"object","minProperties":1,"maxProperties":32,"additionalProperties":{
                    "type":"object","additionalProperties":false,"minProperties":1,"properties":{
                        "location":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-10000,"maximum":10000}},
                        "rotationDegrees":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":-360,"maximum":360}},
                        "scale":{"type":"array","minItems":3,"maxItems":3,"items":{"type":"number","minimum":0.001,"maximum":100}}
                    }}}}), &["projectId","id","expectedCurrentSha256","transforms"]),
        ),
        tool(
            "artifact_register_version",
            "Register one exact self-contained production-model-inbox GLB, static binary FBX, loose OBJ or glTF with an exact sidecar manifest, or a single-model ZIP as a Candidate on an existing Asset, with the verified Current as parent. No arbitrary path, duplicate historical version, production audit, approval or stage change.",
            false,
            schema(json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "parentArtifactId":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                "expectedSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},"relativePath":{"type":"string"},
                "expectedSidecars":{"type":"array","maxItems":31,
                    "description":"Required for loose OBJ or glTF, empty if none; paths relative to the source folder.",
                    "items":{"type":"object","additionalProperties":false,"required":["relativePath","expectedSha256"],
                    "properties":{"relativePath":{"type":"string","minLength":1,"maxLength":160},
                    "expectedSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"}}}}}),
                &["projectId","id","parentArtifactId","expectedSha256","relativePath"]),
        ),
        tool(
            "checkpoint_create",
            "Keep a portable checkpoint of one exact saved Current or Previous GLB in this project. Verifies its bytes; neither changes the active model nor approves a result.",
            false,
            schema(json!({"id":{"type":"string"},"projectId":{"type":"string"},
                "slot":{"enum":["current","previous"]},"artifactId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["id","projectId","slot","artifactId","expectedCurrentSha256"]),
        ),
        tool(
            "checkpoint_list",
            "Read bounded saved checkpoint metadata for one exact native model card. No paths or viewer changes.",
            true, schema(json!({"id":{"type":"string"},"projectId":{"type":"string"}}),&["id","projectId"]),
        ),
        tool(
            "checkpoint_restore",
            "Stage an exact retained checkpoint in Candidate for review, preserving Current and existing history. Requires exact current digest and checkpoint ID; never replaces a pending candidate or approves a result.",
            false,
            schema(json!({"id":{"type":"string"},"projectId":{"type":"string"},
               "checkpointId":{"type":"string","pattern":"^[a-f0-9]{64}$"},
               "expectedCurrentSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
               &["id","projectId","checkpointId","expectedCurrentSha256"]),
        ),
        tool(
            "mcp_diagnostics_get",
            "Confirm this project-scoped stdio request reached a ready native server. Does not attest to another client, a UI, the pipeline or external services.",
            true,
            schema(json!({"projectId":{"type":"string"}}), &["projectId"]),
        ),
        tool(
            "storage_layout_status",
            "Read relative native storage roles in one project or an explicitly selected active Character. Paths describe the layout, not proof files exist; does not inspect other projects or migrate files.",
            true,
            schema(json!({"projectId":{"type":"string"},"kind":{"enum":["project","character"]},
                "id":{"type":"string"}}), &["projectId","kind"]),
        ),
        tool(
            "storage_audit",
            "Read the registered native backup closure in one project or active Character, and verify recorded SHA-256 digests for up to 100 entries within a byte budget. Does not enumerate unknown files, migrate, repair or write.",
            true,
            schema(json!({"projectId":{"type":"string"},"kind":{"enum":["project","character"]},
                "id":{"type":"string"},"maxEntries":{"type":"integer","minimum":1,"maximum":100},
                "offset":{"type":"integer","minimum":0,"maximum":32000}}),
                &["projectId","kind"]),
        ),
        tool(
            "viewer_inspect",
            "Read geometry of an exact saved GLB revision on one native asset or character card. Use asset_get or guided_workflow_get to find the slot SHA-256. No live viewer state or rendering.",
            true,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                "slot":{"enum":["current","candidate","previous"]},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"}}),
                &["projectId", "id", "slot", "expectedSha256"],
            ),
        ),
        tool(
            VIEWER_CAPTURE_READ,
            "Read a human-saved Character Model Review viewport capture in this local project. Use mode latest for checked metadata, then mode read with the exact captureId and expectedPngSha256 for its PNG image (up to 12 MiB). The recorded role and revision are historical; this never operates a live viewer or creates a capture.",
            true,
            viewer_capture_read_schema(),
        ),
        tool(
            VIEWER_CAPTURE_REQUEST,
            "Ask for one native Character viewport PNG. Mode offer reads a short-lived offer the user deliberately armed, not proof that a viewer is still listening. Submit an exact offer, slot, revision and client request ID; status checks that same request and reports its capture only after verifying the exact committed PNG. A request never operates the viewer or saves an image without a separate native click. Use viewer_capture_read for a saved result.",
            false,
            viewer_capture_request_schema(),
        ),
        tool(
            "plan_list",
            "List plans in the scoped project.",
            true,
            list(),
        ),
        tool(
            "task_list",
            "List tasks in the scoped project, including archived records.",
            true,
            list(),
        ),
        tool(
            "plan_get_context",
            "Resolve a plan or task by exact name or ID; read its tasks or blockers.",
            true,
            schema(
                json!({"id":{"type":"string"},"name":{"type":"string"},"kind":{"enum":["plan","task"]}}),
                &[],
            ),
        ),
        tool(
            "task_link_character",
            "Set or clear an exact existing character card link on a native task. Use the current board revision, project ID, scoped task ID, and an explicit character ID or null. Does not launch production, change task status, or edit the character.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "characterId":{"type":["string","null"]},"expectedRevision":{"type":"integer","minimum":0}}),
                &["projectId", "id", "characterId", "expectedRevision"],
            ),
        ),
        tool(
            "task_link_concept",
            "Set or clear a task's exact active Gallery concept. Supply the scoped project and task IDs, current board revision, and concept ID or null. Changes only the link; never starts production.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},
                    "conceptId":{"type":["string","null"]},"expectedRevision":{"type":"integer","minimum":0}}),
                &["projectId", "id", "conceptId", "expectedRevision"],
            ),
        ),
        tool(
            "task_pin_source",
            "Set or clear the source image of a task's already-linked Gallery concept. Supply scoped project/task/concept IDs, latest board revision and image SHA-256 (or null). Selecting also requires the latest conceptRevision. Never starts production.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},"conceptId":{"type":"string"},
                    "imageSha256":{"type":["string","null"]},"conceptRevision":{"type":"integer","minimum":1},
                    "expectedRevision":{"type":"integer","minimum":0}}),
                &[
                    "projectId",
                    "id",
                    "conceptId",
                    "imageSha256",
                    "expectedRevision",
                ],
            ),
        ),
        tool(
            "task_prepare_character",
            "Prepare the saved production route of the task's already-linked character using its exact pinned Gallery source. Attach only that verified reference if needed. Does not select a card in the app, create a character, advance a stage, edit Review, or start generation.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"id":{"type":"string"},"characterId":{"type":"string"},
                    "conceptId":{"type":"string"},"imageSha256":{"type":"string","pattern":"^[0-9a-f]{64}$"},
                    "conceptRevision":{"type":"integer","minimum":1},"expectedRevision":{"type":"integer","minimum":0}}),
                &[
                    "projectId",
                    "id",
                    "characterId",
                    "conceptId",
                    "imageSha256",
                    "conceptRevision",
                    "expectedRevision",
                ],
            ),
        ),
        tool(
            "plan_start",
            "Explicitly create or resume one linked Character or Asset Studio job from an exact plan and selected member task. Read plan_get_context first. Create requires exact pinned Gallery fields and name; Asset Studio create also requires assetMode and target and uses Manual image inputs. Character resume requires characterId and exact Gallery fields; read-only Asset Studio resume uses assetJobId. No automatic selection, approval, advancement, or generation.",
            false,
            plan_start_schema(),
        ),
        tool(
            "plan_create",
            "Create a native plan. Supply an idempotency key before retrying.",
            false,
            create(),
        ),
        tool(
            "plan_update",
            "Update native plan name/description, patch the name, due date, priority, dependencies and/or integer progress (0–100) of one existing milestone via data.milestones, or append one new milestone at zero progress via data.appendMilestone {name}. Use the current board revision. Send milestone operations separately from plan metadata. Completion dependencies still apply. Does not remove or reorder milestones.",
            false,
            schema(
                json!({"id":{"type":"string"},"name":{"type":"string","maxLength":240},
                    "expectedRevision":{"type":"integer","minimum":0},
                    "data":schema(json!({
                        "description":{"type":"string","maxLength":4000},
                        "appendMilestone":schema(json!({"name":{"type":"string","minLength":1,"maxLength":240}}),&["name"]),
                        "milestones":{"type":"array","minItems":1,"maxItems":1,
                            "items":schema(json!({
                                "id":{"type":"string","format":"uuid"},
                                "name":{"type":"string","minLength":1,"maxLength":240},
                                "dueDate":{"type":"string","maxLength":10},
                                "priority":{"type":"string"},
                                "dependencies":{"type":"array","maxItems":100,"uniqueItems":true,"items":{"type":"string","format":"uuid"}},
                                "progress":{"type":"integer","minimum":0,"maximum":100}
                            }),&["id"])}
                    }),&[]),
                }),
                &["id", "expectedRevision"],
            ),
        ),
        tool(
            "task_create",
            "Create a task with optional native plan/parent and an idempotency key.",
            false,
            schema(
                json!({"name":{"type":"string"},"data":{"type":"object"},"parentId":{"type":"string"},"role":{"type":"string"},"idempotencyKey":{"type":"string","minLength":8,"maxLength":200}}),
                &["name"],
            ),
        ),
        tool(
            "task_update",
            "Update task fields, checklist or dependencies using its latest revision.",
            false,
            schema(
                json!({"id":{"type":"string"},"name":{"type":"string"},"data":{"type":"object"},"status":{"type":"string"},"progress":{"type":"integer","minimum":0,"maximum":100},"expectedRevision":{"type":"integer","minimum":0}}),
                &["id", "expectedRevision"],
            ),
        ),
        tool(
            "task_update_progress",
            "Update planned progress, respecting completion guards.",
            false,
            schema(
                json!({"id":{"type":"string"},"progress":{"type":"integer","minimum":0,"maximum":100},"status":{"type":"string"},"expectedRevision":{"type":"integer","minimum":0}}),
                &["id", "progress", "expectedRevision"],
            ),
        ),
        tool(
            "task_link",
            "Link a task to a plan, parent task or prerequisite. Supply the latest revision.",
            false,
            schema(
                json!({"id":{"type":"string"},"parentId":{"type":"string"},"role":{"enum":["task","subtask","parent","dependency","depends_on"]},"expectedRevision":{"type":"integer","minimum":0}}),
                &["id", "parentId", "role", "expectedRevision"],
            ),
        ),
        tool(
            "gallery_import",
            "Append images to an existing active Gallery concept. Files must be manually staged in this project's gallery-inbox. Use reference_list for the latest revision. No character or asset is created.",
            false,
            schema(
                json!({"projectId":{"type":"string"},"conceptId":{"type":"string"},
                    "expectedRevision":{"type":"integer","minimum":1},
                    "files":{"type":"array","minItems":1,"maxItems":64,"items":{"type":"string","maxLength":160}}}),
                &["projectId", "conceptId", "expectedRevision", "files"],
            ),
        ),
        tool(
            "reference_import",
            "Create one new Gallery concept from an exact hashed image manually staged in this project's gallery-inbox. Exact replay returns the original concept; use gallery_import to append to an existing concept.",
            false,
            schema(json!({"projectId":{"type":"string"},"fileName":{"type":"string","maxLength":160},
                "expectedSha256":{"type":"string","pattern":"^[a-f0-9]{64}$"},
                "idempotencyKey":{"type":"string","minLength":8,"maxLength":160}}),
                &["projectId","fileName","expectedSha256","idempotencyKey"]),
        ),
        tool(
            "reference_list",
            "List native Gallery concepts in this project.",
            true,
            list(),
        ),
        tool(
            "reference_update",
            "Update a Gallery concept's name or description with its latest revision.",
            false,
            edit(),
        ),
        tool(
            "unity_report_list",
            "Read native Unity verification reports saved in this project. Search report names and summaries without regard to case, then apply offset and limit.",
            true,
            list(),
        ),
        tool(
            "unity_report_create",
            "Create an unrecorded Unity Activity draft in this project. Links use IDs from task_list. No Unity execution or publication.",
            false,
            schema(
                json!({"name":{"type":"string","maxLength":240},"projectId":{"type":"string"},
                    "summary":{"type":"string","maxLength":4000},
                    "category":{"enum":["General","Shader","Mechanic","Scene","Bug fix","Performance","Other"]},
                    "checks":{"type":"array","maxItems":120,"items":{"type":"string"}},
                    "taskIds":{"type":"array","maxItems":500,"items":{"type":"string"}},
                    "idempotencyKey":{"type":"string","minLength":8,"maxLength":160}}),
                &["name"],
            ),
        ),
        tool(
            "unity_report_attach",
            "Fill vacant slots on an unarchived draft at the expected revision. Use only PNG/MP4 file names from the project's manually staged unity-evidence-inbox. No replacement or publication.",
            false,
            schema(
                json!({"id":{"type":"string"},"projectId":{"type":"string"},"expectedRevision":{"type":"integer","minimum":1},
                    "evidence":{"type":"object","minProperties":1,"additionalProperties":false,
                        "properties":{"before":{"type":"string"},"after":{"type":"string"},
                         "beforeVideo":{"type":"string"},"afterVideo":{"type":"string"}}}}),
                &["id", "expectedRevision", "evidence"],
            ),
        ),
        tool(
            "unity_report_publish",
            "Publish a verification report. Evidence must be staged inside the project's unity-evidence-inbox.",
            false,
            schema(
                json!({"name":{"type":"string"},"summary":{"type":"string"},"unityProjectPath":{"type":"string"},
                "projectId":{"type":"string"},"category":{"enum":["General","Shader","Mechanic","Scene","Bug fix","Performance","Other"]},
                "checks":{"type":"array","items":{"type":"string"}},"taskIds":{"type":"array","items":{"type":"string"}},
                "evidence":{"type":"object"},"missingEvidence":{"type":"object"},"videoViews":{"type":"array"},
                "idempotencyKey":{"type":"string"}}),
                &[
                    "name",
                    "summary",
                    "unityProjectPath",
                    "category",
                    "idempotencyKey",
                ],
            ),
        ),
        tool(
            "unity_report_replace_evidence",
            "Process a replacement from the project's evidence inbox and keep the previous version.",
            false,
            schema(
                json!({"id":{"type":"string"},"expectedRevision":{"type":"integer"},"role":{"enum":["before","after","gif","video","beforeVideo","afterVideo"]},
                "path":{"type":"string"},"reason":{"type":"string"},"idempotencyKey":{"type":"string"},"viewId":{"type":"string"}}),
                &[
                    "id",
                    "expectedRevision",
                    "role",
                    "path",
                    "reason",
                    "idempotencyKey",
                ],
            ),
        ),
    ]
}

fn live_review(review: crate::workspace::Review) -> J {
    json!({"current":review.current,"candidate":review.candidate,"previous":review.previous})
}

fn as_json(v: impl Serialize) -> R<J> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

fn str_arg<'a>(args: &'a Map<String, J>, key: &str) -> R<Option<&'a str>> {
    args.get(key)
        .map(|v| v.as_str().ok_or_else(|| format!("{key} must be a string.")))
        .transpose()
}
fn required<'a>(args: &'a Map<String, J>, key: &str) -> R<&'a str> {
    str_arg(args, key)?
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| format!("{key} is required."))
}
fn int_arg(args: &Map<String, J>, key: &str) -> R<Option<u64>> {
    args.get(key)
        .map(|v| {
            v.as_u64()
                .ok_or_else(|| format!("{key} must be a nonnegative integer."))
        })
        .transpose()
}
fn page(args: &Map<String, J>) -> R<(String, usize, usize)> {
    let query = str_arg(args, "query")?.unwrap_or_default();
    if query.chars().count() > 500 {
        return Err("query is too long.".into());
    }
    let limit = int_arg(args, "limit")?.unwrap_or(100);
    if !(1..=500).contains(&limit) {
        return Err("limit must be 1–500.".into());
    }
    let offset = int_arg(args, "offset")?.unwrap_or(0);
    Ok((
        query.trim().to_lowercase(),
        usize::try_from(offset).unwrap_or(usize::MAX),
        limit as usize,
    ))
}
fn payload(args: &Map<String, J>, fields: &[&str]) -> R<Map<String, J>> {
    let data = match args.get("data") {
        None => Map::new(),
        Some(v) => v.as_object().cloned().ok_or("data must be an object.")?,
    };
    if let Some(key) = data.keys().find(|k| !fields.contains(&k.as_str())) {
        return Err(format!("Native project MCP does not support data.{key}."));
    }
    Ok(data)
}
fn parse_status(text: &str) -> R<plan::Status> {
    let s = text.trim().to_lowercase().replace([' ', '-'], "_");
    match s.as_str() {
        "to_do" | "todo" => Ok(plan::Status::Todo),
        "in_progress" => Ok(plan::Status::InProgress),
        "review" | "in_review" => Ok(plan::Status::Review),
        "blocked" => Ok(plan::Status::Blocked),
        "done" => Ok(plan::Status::Done),
        "cancelled" | "canceled" => Ok(plan::Status::Cancelled),
        _ => Err("Invalid task status.".into()),
    }
}
fn parse_priority(text: &str) -> R<plan::Priority> {
    plan::Priority::VALUES
        .iter()
        .find(|(_, label)| label.eq_ignore_ascii_case(text.trim()))
        .map(|(value, _)| *value)
        .ok_or("Invalid task priority.".into())
}
fn creation_key(args: &Map<String, J>, domain: &str) -> R<Option<String>> {
    match str_arg(args, "idempotencyKey")? {
        None => Ok(None),
        Some(s) if (8..=200).contains(&s.chars().count()) && !s.chars().any(char::is_control) => {
            Ok(Some(format!("{domain}:{:x}", Sha256::digest(s.as_bytes()))))
        }
        _ => Err("Invalid idempotency key.".into()),
    }
}

impl Scope {
    fn id(&self, domain: &str, native: plan::Id) -> String {
        // IDs sent over MCP are project-bound, not a local counter a different
        // project's caller could accidentally use. Format is UUID-compatible.
        let mut d: [u8; 32] =
            Sha256::digest(format!("aetherflow:{}/{domain}/{native}", self.id)).into();
        d[6] = (d[6] & 0x0f) | 0x50;
        d[8] = (d[8] & 0x3f) | 0x80;
        let h: String = d[..16].iter().map(|b| format!("{b:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &h[..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    }
    fn plan_id(&self, b: &plan::Board, s: &str) -> R<plan::Id> {
        b.plans
            .iter()
            .map(|p| p.id)
            .find(|id| self.id("plan", *id) == s)
            .ok_or("Plan not found in this project.".into())
    }
    fn task_id(&self, b: &plan::Board, s: &str) -> R<plan::Id> {
        b.tasks
            .iter()
            .map(|t| t.id)
            .find(|id| self.id("task", *id) == s)
            .ok_or("Task not found in this project.".into())
    }
    fn task(&self, b: &plan::Board, t: &plan::Task) -> J {
        json!({"id":self.id("task",t.id),"kind":"task","name":t.name,"revision":b.revision(),"data":{
            "description":t.description,"status":t.status.label(),"priority":t.priority.label(),
            "characterId":t.character_id,"conceptId":t.concept_id,
            "sourceImageSha256":t.source.as_ref().map(|p| &p.image_sha256),
            "dueDate":t.due,"progress":t.progress,"archived":t.archived,
            "planId":t.plan_id.map(|x|self.id("plan",x)),"milestoneId":t.milestone_id.map(|x|self.id("milestone",x)),
            "parentId":t.parent_id.map(|x|self.id("task",x)),
            "dependencies":t.dependencies.iter().map(|x|self.id("task",*x)).collect::<Vec<_>>(),
            "checklist":t.checklist.iter().map(|x|json!({"id":self.id("step",x.id),"name":x.name,"completed":x.done})).collect::<Vec<_>>()
        }})
    }
    fn plan(&self, b: &plan::Board, p: &plan::Plan) -> J {
        json!({"id":self.id("plan",p.id),"kind":"plan","name":p.name,"revision":b.revision(),"data":{
            "description":p.description,"status":"active","milestones":p.milestones.iter().map(|m|json!({
                "id":self.id("milestone",m.id),"name":m.name,"dueDate":m.due,"priority":m.priority.label(),
                "progress":m.progress,"dependencies":m.dependencies.iter().map(|x|self.id("milestone",*x)).collect::<Vec<_>>()
            })).collect::<Vec<_>>()
        }})
    }
    fn task_list(&self, b: &plan::Board, args: &Map<String, J>) -> R<Vec<J>> {
        let (q, o, l) = page(args)?;
        Ok(b.tasks
            .iter()
            .filter(|t| {
                t.name.to_lowercase().contains(&q) || t.description.to_lowercase().contains(&q)
            })
            .skip(o)
            .take(l)
            .map(|t| self.task(b, t))
            .collect())
    }

    fn call(&self, name: &str, args: &Map<String, J>) -> R<J> {
        if name == "blender_uv_surface" {
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            let mut fields = args.clone();
            fields.remove("mode");
            return match required(args, "mode")? {
                "mask" => {
                    let request: crate::production::UvMaskRequest =
                        serde_json::from_value(J::Object(fields)).map_err(|_| {
                            "Supply the exact project, character, saved BLEND and bounded UV region."
                        })?;
                    crate::production::save_uv_mask(&self.root, &request)
                }
                "capture" => {
                    let request: crate::production::SurfaceRequest =
                        serde_json::from_value(J::Object(fields)).map_err(|_| {
                            "Capture takes only the exact project, character, revision and saved BLEND SHA-256."
                        })?;
                    crate::production::save_surface(&self.root, &request)
                }
                "restore" => {
                    let request: crate::production::SurfaceRestoreRequest =
                        serde_json::from_value(J::Object(fields)).map_err(|_| {
                            "Restore takes the exact project, character, revision, approved BLEND SHA-256 and snapshot ID."
                        })?;
                    crate::production::restore_surface(&self.root, &request)
                }
                _ => Err("Choose mask, capture, or restore.".into()),
            };
        }
        if matches!(name, "character_list_deleted" | "character_delete_preview" | "character_delete" | "character_restore") {
            let (root, info) = projects::inspect_project(&self.root)?;
            if root != self.root || info.id != self.id || required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            if name == "character_list_deleted" {
                if args.keys().any(|k| !matches!(k.as_str(), "projectId" | "query" | "offset" | "limit")) {
                    return Err("Archived list takes only project and optional paging.".into());
                }
                let (q, o, l) = page(args)?;
                let catalog = characters::Catalog::open(&root)?;
                return Ok(json!(catalog.archived_entries()
                    .filter(|card| card.name.to_lowercase().contains(&q) || card.id.contains(&q))
                    .skip(o).take(l.min(200))
                    .map(|card| json!({"id":card.id,"name":card.name,"stage":card.stage,"archived":true}))
                    .collect::<Vec<_>>()));
            }
            if args.len() != 3 {
                return Err("Supply only the exact project, character and preview fields.".into());
            }
            let id = required(args, "id")?;
            let preview = name == "character_delete_preview";
            let restoring = if preview {
                match required(args, "mode")? {
                    "archive" => false,
                    "restore" => true,
                    _ => return Err("Choose archive or restore.".into()),
                }
            } else {
                name == "character_restore"
            };
            let shown = characters::Catalog::lifecycle_preview(&root, &self.id, id, restoring)?;
            let proof = shown.proof()?;
            if !preview && required(args, "previewSha256")? != proof {
                return Err("The character or stage changed. Create a fresh preview and check it first.".into());
            }
            if !preview {
                characters::Catalog::apply_lifecycle(&root, &self.id, &shown)?;
            }
            let card = shown.card();
            return Ok(json!({"projectId":self.id,"id":card.id,"name":card.name,"stage":card.stage,
                "mode":if restoring { "restore" } else { "archive" },"previewSha256":proof,"applied":!preview,
                "filesRetained":true,"historyRetained":true,"linkedRecordsRetained":true}));
        }
        if name == VIEWER_CAPTURE_REQUEST {
            use crate::viewer_capture_request::{self as request, Binding};
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            let character = required(args, "characterId")?;
            if !characters::valid_id(character) {
                return Err("Provide an exact Character card ID.".into());
            }
            let mode = required(args, "mode")?;
            return match mode {
                "offer" if args.len() == 3 => request::discover(&self.root, &self.id, character),
                "offer" => Err("Offer discovery takes only the project and Character scope.".into()),
                "submit" | "status" => request::submit_or_status(
                    &self.root,
                    Binding {
                        project_id: self.id.clone(),
                        character_id: character.into(),
                        slot: required(args, "slot")?.into(),
                        revision_sha256: required(args, "expectedRevisionSha256")?.into(),
                        card_epoch: None,
                    },
                    request::parse_id(required(args, "offerId")?)?,
                    request::parse_id(required(args, "requestId")?)?,
                    mode == "submit",
                ),
                _ => Err("Choose offer, submit or status.".into()),
            };
        }
        if name == "asset_job_manual_image_prompts_save" {
            if args.contains_key("mode") {
                let req = serde_json::from_value(J::Object(args.clone())).map_err(
                    |_| "Supply mode:'batch', exact job/workflow revisions and 1–8 closed manual prompt outputs.",
                )?;
                return crate::asset_studio_jobs::catalog::image_roles::prompt_batch::save(
                    &self.root, &self.id, req,
                );
            }
            let req = serde_json::from_value(J::Object(args.clone())).map_err(
                |_| "Supply exact job/workflow revisions and one image:front prompt output.",
            )?;
            return crate::asset_studio_jobs::catalog::image_roles::saved_prompt::save_front_mcp(
                &self.root, &self.id, req,
            );
        }
        if name == "asset_job_return_submit" {
            if args.get("stage").and_then(J::as_str) == Some("material") {
                use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                    MaterialSubmitRequest, submit_prop_material,
                };
                if args.contains_key("operationId") {
                    return Err(
                        "Only the geometry stage uses the photo operationId; omit it for material."
                            .into(),
                    );
                }
                let req: MaterialSubmitRequest = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply one to four exact registered artifactId and itemId assignments for material.")?;
                return submit_prop_material(&self.root, &self.id, req);
            }
            if !args.contains_key("operationId") {
                return Err("Missing argument: operationId.".into());
            }
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply one exact artifactId and itemId assignment for Geometry.")?;
            return crate::asset_studio_jobs::catalog::image_roles::module_return::submit(
                &self.root, &self.id, req,
            );
        }
        if name == "asset_job_return_map" {
            if args.get("stage").and_then(J::as_str) == Some("material") {
                use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                    MaterialMapRequest, map_prop_material,
                };

                if args.contains_key("operationId") {
                    return Err("Only Geometry module mapping uses the photo operationId.".into());
                }
                let req: MaterialMapRequest = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply one registered artifact and exact shared prop, or one to four exact material assignments without single-row fields.")?;
                return map_prop_material(&self.root, &self.id, req);
            }
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply one registered artifact and the exact Geometry scope.")?;
            return crate::asset_studio_jobs::catalog::image_roles::module_return::map_return(
                &self.root, &self.id, req,
            );
        }
        if name == "asset_job_shared_import" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply one inbox GLB, static binary FBX, loose OBJ or single-model ZIP and an exact shared sheet scope.")?;
            return crate::asset_studio_jobs::catalog::image_roles::shared_sheet::register_model(
                &self.root, &self.id, req,
            );
        }
        if name == "asset_job_shared_submit" {
            let req: crate::asset_studio_jobs::catalog::image_roles::shared_sheet::Submit =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply one exact registered shared GLB, accepted sheet and workflow revision.")?;
            return crate::asset_studio_jobs::catalog::image_roles::shared_sheet::submit_shared(
                &self.root, &self.id, req,
            );
        }
        if name == "asset_job_handoff_prepare" {
            if args.get("kind").and_then(J::as_str) == Some("geometry") {
                use crate::asset_studio_jobs::catalog::image_roles::photo_export::prepare_geometry_handoff;
                let request = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply only exact project, job and workflow revision with kind geometry.")?;
                return prepare_geometry_handoff(&self.root, &self.id, request)
                    .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
            }
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                TextureHandoffRequest, prepare_texture_handoff,
            };
            let request: TextureHandoffRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(
                    |_| "Supply exact project, job and workflow revision with kind texture.",
                )?;
            return prepare_texture_handoff(&self.root, &self.id, request);
        }
        if name == "asset_job_export" {
            use crate::asset_studio_jobs::assembly::delivery::{Request, export_mcp};
            let request: Request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply only the exact project, Assembly job, workflow revision and optional GLB flag.")?;
            return export_mcp(&self.root, &self.id, request);
        }
        if name == "asset_job_surface_run" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                InspectRequest, InventoryRequest, PartitionRequest, run_inspection, run_inventory,
                run_partition,
            };
            match args.get("mode").and_then(J::as_str) {
                Some("guide") => {
                    use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{GuideRequest, run_guide};
                    let request: GuideRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply the exact job scope and an accepted shared source ID or Module item, geometry ID and hash.")?;
                    return run_guide(&self.root, &self.id, request)
                        .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
                }
                Some("normalize") => {
                    use crate::asset_studio_jobs::catalog::image_roles::candidate::normalize_candidate;
                    let request = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply the exact job scope, accepted Color views, pixel bounds and optional canvas.")?;
                    return normalize_candidate::prepare(&self.root, &self.id, request)
                        .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
                }
                Some("crop") => {
                    use crate::asset_studio_jobs::catalog::image_roles::candidate::{CropRequest, crop_for_mcp};
                    let request: CropRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply the exact job scope, accepted color ID and hash, and a pixel rectangle.")?;
                    return crop_for_mcp(&self.root, &self.id, request)
                        .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
                }
                Some("sheet") => {
                    use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                        SheetBuildRequest, build_for_mcp,
                    };
                    let request: SheetBuildRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply the exact job scope, ordered accepted Front items and optional native 2048 size.")?;
                    return build_for_mcp(&self.root, &self.id, request)
                        .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
                }
                Some("foliage") => {
                    use crate::asset_studio_jobs::catalog::image_roles::foliage::{
                        Request, run_mcp,
                    };
                    let request:Request=serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_|"Supply only the exact project, Geometry job, workflow revision and foliage itemId.")?;
                    return run_mcp(&self.root, &self.id, request);
                }
                Some("assemble") => {
                    use crate::asset_studio_jobs::assembly::{AssembleRequest, assemble_for_mcp};
                    let request: AssembleRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply only the exact project, job, workflow revision and assemble mode.")?;
                    return assemble_for_mcp(&self.root, &self.id, request);
                }
                Some("inspect") => {
                    let request: InspectRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply exact job scope, shared source, inventory operation and component IDs for inspect.")?;
                    return run_inspection(&self.root, &self.id, request);
                }
                Some("partition") => {
                    let request: PartitionRequest = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Supply exact shared source and inventory scope and explicit componentId/itemId/faceIndices rows for partition.")?;
                    return run_partition(request, &self.root, &self.id);
                }
                _ => {}
            }
            let request: InventoryRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply exact job scope and reviewed shared source for inventory mode only.")?;
            return run_inventory(&self.root, &self.id, request);
        }
        if name == "asset_job_components_list" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                ComponentPage, components_list,
            };
            let request: ComponentPage = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply the exact completed shared inventory and bounded page.")?;
            return components_list(&self.root, &self.id, request);
        }
        if name == "asset_job_model_import" {
            if args.get("stage").and_then(J::as_str) == Some("material") {
                use crate::asset_studio_jobs::catalog::image_roles::shared_sheet::{
                    MaterialRegisterRequest, register_prop_material,
                };
                let req: MaterialRegisterRequest = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply one inbox GLB, binary FBX, loose OBJ or single-model ZIP for the exact shared prop material, without operationId.")?;
                return register_prop_material(&self.root, &self.id, req);
            }
            if !args.contains_key("stage") && !args.contains_key("operationId") {
                return Err("Missing argument: operationId.".into());
            }
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply one inbox GLB, static binary FBX, loose OBJ or single-model ZIP and an exact module import scope.")?;
            return crate::asset_studio_jobs::catalog::image_roles::module_return::register(
                &self.root, &self.id, req,
            );
        }
        if matches!(
            name,
            "asset_job_shared_sheets" | "asset_job_photos_read" | "asset_job_photos_export" | "asset_job_photos_recreate"
        ) {
            use crate::asset_studio_jobs::catalog::image_roles::{photo_export, shared_sheet};
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            let id = required(args, "id")?;
            let revision =
                int_arg(args, "expectedRevision")?.ok_or("expectedRevision is required.")?;
            if name == "asset_job_shared_sheets" {
                return shared_sheet::list_for_mcp(&self.root, &self.id, id, revision);
            }
            if name == "asset_job_photos_export" {
                return photo_export::export_for_mcp(&self.root, &self.id, id, revision);
            }
            if name=="asset_job_photos_recreate" {
                return photo_export::recreate(&self.root,&self.id,id,revision,required(args,"operationId")?)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            return photo_export::read(
                &self.root,
                &self.id,
                id,
                revision,
                required(args, "operationId")?,
            );
        }
        if name == "guided_source_add" {
            let request: characters::GallerySourceAdd = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply the exact native project, character, workflow and ordered source roster, plus Gallery concept, revision and image SHA-256.")?;
            return characters::add_gallery_source(&self.root, &self.id, request).map_err(|error| {
                error.replace(self.root.to_string_lossy().as_ref(), "<project>")
            });
        }
        if matches!(name, "task_prepare_character" | "plan_start") {
            let result = if name == "plan_start" {
                self.resume_plan(args)
            } else {
                self.prepare_character(args, false)
            };
            return result.map_err(|error| {
                // Storage errors may include a manifest's path. Expose only its
                // project-relative location, not the machine's directory.
                let root = self.root.to_string_lossy();
                error.replace(root.as_ref(), "<project>")
            });
        }
        if name == "guided_rig_handoff_prepare" {
            let req: crate::production::PrepareRigHandoffMcp =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact local rig handoff arguments.")?;
            return crate::production::prepare_local_rig_handoff(&self.root, &self.id, req)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name=="guided_handoff_export_directory" {
            if let Some(mode)=args.get("mode"){
                let mut exact=args.clone(); exact.remove("mode");
                if mode.as_str()==Some("texture-groups") {
                    let req:crate::production::TextureDeliveryBatch=serde_json::from_value(J::Object(exact))
                        .map_err(|_|"Use the exact verified batch package receipt from guided_handoff_inspect.")?;
                    return crate::production::export_texture_group_batch(&self.root,&self.id,req)
                        .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
                }
                if mode.as_str()==Some("texture-group") {
                    let req:crate::production::TextureArchivePreparation=serde_json::from_value(J::Object(exact))
                        .map_err(|_|"Use the exact texture group, partition and package lineage from guided_handoff_inspect.")?;
                    return crate::production::export_texture_group(&self.root,&self.id,req)
                        .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
                }
                if mode.as_str()!=Some("early"){return Err("Use an exact early or texture handoff, or omit mode for saved Rig.".into());}
                let req=serde_json::from_value(J::Object(exact))
                    .map_err(|_|"Use the prepared receipt from guided_handoff_inspect.")?;
                return crate::production::early_handoff_directory::export_current(&self.root,&self.id,req)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            let req=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact current Character rig handoff receipt and revision.")?;
            return crate::production::export_saved_rig_handoff(&self.root,&self.id,req)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_rig_handoff_verify" {
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            return crate::production::verify_saved_handoff(
                &self.root,
                &self.id,
                required(args, "characterId")?,
                int_arg(args, "expectedRevision")?.ok_or("expectedRevision is required.")?,
                required(args, "expectedReceiptSha256")?,
            );
        }
        if name == "asset_job_list_deleted" {
            let (query, offset, limit) = page(args)?;
            return crate::asset_studio_jobs::archive::list_mcp(
                &self.root, &self.id, required(args, "projectId")?, &query, offset, limit,
            );
        }
        if name == "asset_job_delete_preview" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact Asset Studio archive preview arguments.")?;
            return crate::asset_studio_jobs::archive::preview_mcp(&self.root, &self.id, req);
        }
        if matches!(name, "asset_job_delete" | "asset_job_restore") {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid matching Asset Studio archive confirmation.")?;
            return crate::asset_studio_jobs::archive::commit_mcp(
                &self.root, &self.id, name == "asset_job_restore", req,
            );
        }
        if name == "asset_job_image_context" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact Asset Studio image context arguments.")?;
            return crate::asset_studio_jobs::catalog::image_roles::inbox_return::context(
                &self.root, &self.id, req,
            ).map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "asset_job_image_stage" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact Asset Studio image return arguments.")?;
            return crate::asset_studio_jobs::catalog::image_roles::inbox_return::stage(
                &self.root, &self.id, req,
            ).map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "asset_job_submit_outputs" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply the exact project, draft, manual-images mode, revision and bounded outputs.")?;
            return crate::asset_studio_jobs::catalog::image_roles::inbox_return::stage_batch(
                &self.root, &self.id, req,
            ).map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_rig_return_stage" {
            let req: crate::production::StageRigReturnMcp =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact returned-rig filing arguments.")?;
            return crate::production::stage_rig_return_mcp(&self.root, &self.id, req)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_validate" {
            let checked = match required(args, "stepKey")? {
                "receive-rig" => {
                    let req: crate::production::AuditReceiveRigMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_| "Supply the exact native Receive rig audit mapping arguments.")?;
                    crate::production::audit_receive_rig_mcp(&self.root, &self.id, req)
                }
                "texture-repair" if args.get("choice").and_then(J::as_str)==Some("reaudit-scoped-workbench") => {
                    let req:crate::production::ReauditScopedWorkbenchMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_|"Supply the exact scoped operation, model, audit and preview pins.")?;
                    crate::production::reaudit_scoped_workbench(&self.root,&self.id,req)
                }
                "texture-repair" if args.get("choice").and_then(J::as_str)==Some("reaudit-workbench") => {
                    let req:crate::production::ReauditWorkbenchMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_|"Supply the exact saved Workbench model, audit and preview pins.")?;
                    crate::production::reaudit_saved_workbench_mcp(&self.root,&self.id,req)
                }
                "texture-repair" if args.get("choice").and_then(J::as_str)==Some("reaudit") => {
                    let req:crate::production::ReauditSavedTextureMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_|"Supply the exact saved Texture model, audit, preview and map pins.")?;
                    crate::production::reaudit_saved_texture_mcp(&self.root,&self.id,req)
                }
                "texture-repair" => {
                    let req: crate::production::AuditTextureKeepMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_| "Supply an explicit keep decision and exact texture base pin.")?;
                    crate::production::audit_texture_keep_mcp(&self.root, &self.id, req)
                }
                "weight-cleanup" => {
                    let req: crate::production::WeightReauditMcp =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_| "Supply the exact current Weight model, audit and preview pins.")?;
                    crate::production::reaudit_weight_candidate(&self.root,&self.id,req)
                }
                "finish" => {
                    let req:crate::production::ReauditFinalRequest =
                        serde_json::from_value(J::Object(args.clone()))
                            .map_err(|_|"Supply the exact Final GLB, approved master and independent audit pins.")?;
                    crate::production::reaudit_final_candidate(&self.root,&self.id,req)
                }
                _ => Err("Choose an exact native Receive rig, texture keep, Weight, or Final candidate audit.".into()),
            };
            return checked.map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_rig_return_verify" {
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            return crate::production::verify_saved_return(
                &self.root,
                &self.id,
                required(args, "characterId")?,
                int_arg(args, "expectedRevision")?.ok_or("expectedRevision is required.")?,
                required(args, "expectedAuditSha256")?,
            );
        }
        if name == "guided_handoff_inspect" {
            let request: crate::production::HandoffInspection =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid texture handoff inspection arguments.")?;
            return crate::production::inspect_handoff(&self.root, &self.id, request);
        }
        if name == "guided_components_list" {
            let request: crate::production::ComponentList =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid component inventory arguments.")?;
            return crate::production::list_components(&self.root, &self.id, request);
        }
        if name == "guided_handoff_prepare" {
            let request: crate::production::HandoffPreparation =
                serde_json::from_value(J::Object(args.clone())).map_err(
                    |_| "Supply one exact texture group or allGroups, the partition and workflow revision.",
                )?;
            return crate::production::prepare_handoff(&self.root, &self.id, request);
        }
        if name == "guided_handoff_archive_prepare" {
            let mode=required(args,"mode")?;
            let mut body=args.clone();body.remove("mode");
            if mode=="texture-archive" {
                let req:crate::production::TextureArchivePreparation=serde_json::from_value(J::Object(body))
                    .map_err(|_|"Use the exact verified texture group package lineage, group and partition.")?;
                return crate::production::prepare_texture_archive(&self.root,&self.id,req)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            if mode=="manual-rig-archive" {
                let req:crate::production::ExportSavedHandoff=serde_json::from_value(J::Object(body))
                    .map_err(|_|"Use the exact active saved manual rig receipt.")?;
                return crate::production::prepare_manual_rig_archive(&self.root,&self.id,req)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            let request=serde_json::from_value(J::Object(body)).map_err(|_|"Use the exact current archive handoff receipt.")?;
            return match mode{
                "depth-archives"=>crate::production::early_handoff_directory::prepare_depth_archives(&self.root,&self.id,request),
                    "segmentation-archive"=>crate::production::early_handoff_directory::prepare_segmentation_archive(&self.root,&self.id,request),
                _=>Err("Choose an exact supported archive handoff mode.".into()),
            }.map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_asset_preview_status" {
            let request: crate::production::PreviewStatusRequest =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid saved preview status arguments.")?;
            return crate::production::read_preview_status(&self.root, &self.id, request);
        }
        if name == "guided_asset_preview_retry" {
            let request:crate::production::PreviewRetryRequest=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact returned rig and saved preview SHA-256.")?;
            return crate::production::retry_saved_rig_preview(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_correction_submit" {
            let request:crate::production::TextureCorrectionRequest=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use one exact accepted Texture reference and a verified inbox correction.")?;
            return crate::production::stage_texture_correction(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if matches!(name, "guided_context_get" | "guided_context_ack") {
            use crate::production::production_session::{SourceContextKind, acknowledge_source_context_mcp, source_context_status_mcp};
            let mut params = args.clone();
            let kind: SourceContextKind = match params.remove("contextKind") {
                Some(value) => serde_json::from_value(value)
                    .map_err(|_| "Use contextKind source-note, reference-plan, color-prompt, depth-prompt or texture-prompt.")?,
                None => SourceContextKind::default(),
            };
            let slot = match params.remove("slotId") {
                Some(J::String(value)) => Some(value),
                Some(_) => return Err("Use one exact prompt slot ID.".into()),
                None => None,
            };
            let group = match params.remove("groupId") {
                Some(J::String(value)) if !value.is_empty() && value.len() <= 128 => Some(value),
                Some(_) => return Err("Use one exact texture group ID.".into()),
                None => None,
            };
            let acknowledgment = if name == "guided_context_ack" {
                Some(serde_json::from_value(params.remove("acknowledgment")
                    .ok_or("Supply the saved request and skill hashes.")?)
                    .map_err(|_| "Supply the exact request SHA-256 and skill closure hash map.")?)
            } else { None };
            let request = serde_json::from_value(J::Object(params))
                .map_err(|_| "Supply the exact Character revision and artwork hashes.")?;
            return match acknowledgment {
                Some(ack) => acknowledge_source_context_mcp(&self.root, &self.id, request, kind, slot.as_deref(), group.as_deref(), ack),
                None => source_context_status_mcp(&self.root, &self.id, request, kind, slot.as_deref(), group.as_deref()),
            }.map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_session_binding_get" {
            let request=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Supply the exact Character revision and saved reference hashes.")?;
            return crate::production::production_session::binding_status_mcp(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_material_audit" {
            let request: crate::production::MaterialEvidenceRequest =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid saved material evidence arguments.")?;
            return crate::production::read_material_evidence(&self.root, &self.id, request);
        }
        if name == "model_workbench_get_context" {
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            if args.contains_key("mode") {
                let request = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Supply the exact Module mode, project, job, item and revision.")?;
                return crate::asset_studio_jobs::catalog::image_roles::module_return::workbench::context_mcp(
                    &self.root, &self.id, request,
                ).map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
            }
            if args.contains_key("assetJobId") || args.contains_key("assetItemId") {
                return Err("Use asset-module mode for an exact Module item.".into());
            }
            return crate::production::character_workbench_context(
                &self.root,
                &self.id,
                required(args, "id")?,
                int_arg(args, "expectedRevision")?.ok_or("expectedRevision is required.")?,
                required(args, "artifactId")?,
            );
        }
        if name == "model_workbench_asset_preview_retry" {
            let request=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact accepted Shared Prop original and saved preview hash.")?;
            return crate::asset_studio_jobs::catalog::image_roles::shared_sheet::retry_material_preview_mcp(
                &self.root,&self.id,request
            ).map_err(|error|error.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "model_workbench_asset_preview_status" {
            if args.contains_key("source") || args.contains_key("expectedPreviewSha256") {
                let request: crate::asset_studio_jobs::catalog::image_roles::shared_sheet::MaterialPreviewRetryRequest =
                    serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_|"Use the exact accepted Shared Prop original and saved preview hash.")?;
                return request.status_mcp(&self.root, &self.id)
                    .map_err(|error|error.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            let request=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact accepted Module GLB and Geometry revision.")?;
            return crate::asset_studio_jobs::catalog::image_roles::module_return::workbench::preview_status_mcp(
                &self.root,&self.id,request
            ).map_err(|error|error.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "model_workbench_prepare_request" {
            if args.contains_key("id") {
                let request=serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_|"Supply the exact Character texture source, revision and inspection or textures purpose.")?;
                return crate::production::prepare_character_workbench_request(&self.root,&self.id,request)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
            }
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply the exact Module source, job, item, revision and supported purpose.")?;
            return crate::asset_studio_jobs::catalog::image_roles::module_return::workbench::prepare_mcp(
                &self.root, &self.id, request,
            ).map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if matches!(name, "blender_job_list" | "blender_job_events") {
            if required(args,"projectId")?!=self.id {
                return Err("The requested project does not match this session.".into());
            }
            let journal=crate::production::blender_jobs::Journal::native(&self.root,&self.id)?;
            if name=="blender_job_list" {
                let (_,offset,limit)=page(args)?;
                return journal.list(args.get("characterId").and_then(J::as_str),limit,offset);
            }
            let id=uuid::Uuid::parse_str(required(args,"jobId")?)
                .map_err(|_|"Choose one exact Blender job ID.")?;
            return journal.events(id);
        }
        if matches!(name,"operation_begin"|"operation_finish") {
            if required(args,"projectId")?!=self.id {
                return Err("The requested project does not match this session.".into());
            }
            if required(args,"mode")?!="character-texture" {
                return Err("This native lifecycle currently supports the exact Character Texture Workbench only.".into());
            }
            let mut wire=args.clone();
            wire.remove("mode");
            // Both tools dispatch to the existing exact native owner, source,
            // operation and audit checks. Never accept generic success reports.
            let result=if name=="operation_begin" {
                wire.insert("purpose".into(),json!("textures"));
                let request=serde_json::from_value(J::Object(wire))
                    .map_err(|_| "Invalid exact Character Texture Workbench operation arguments.")?;
                crate::production::begin_character_correction(&self.root,&self.id,request)
            } else {
                if required(args,"action")?!="submit-for-review" {
                    return Err("The operation must be audited and filed for review.".into());
                }
                wire.remove("action");
                let request=serde_json::from_value(J::Object(wire))
                    .map_err(|_| "Invalid exact Character Texture Workbench submission arguments.")?;
                crate::production::submit_character_workbench(&self.root,&self.id,request)
            };
            return result.map_err(|error|error.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "model_workbench_asset_material_submit" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet;
            let request:shared_sheet::MaterialEditAuditRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact accepted material, managed operation and working BLEND hash.")?;
            return shared_sheet::submit_material_edit_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_asset_material_audit" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet;
            let request:shared_sheet::MaterialEditAuditRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact accepted material, managed operation and working BLEND hash.")?;
            return shared_sheet::audit_material_edit_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_asset_material_begin" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet;
            let request:shared_sheet::MaterialEditBeginRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact accepted material source, named target and editing note.")?;
            return shared_sheet::begin_material_edit_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_asset_material_context" {
            use crate::asset_studio_jobs::catalog::image_roles::shared_sheet;
            let request:shared_sheet::MaterialEditContextRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact accepted shared-prop material pins.")?;
            return shared_sheet::material_edit_context_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_asset_begin" {
            use crate::asset_studio_jobs::catalog::image_roles::module_return::workbench;
            let request:workbench::BeginManagedRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact approved Module candidate, mesh and editing note.")?;
            return workbench::begin_managed_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_asset_submit" {
            use crate::asset_studio_jobs::catalog::image_roles::module_return::workbench;
            let request:workbench::SubmitManagedRequest = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact approved Module, prepared operation and edited BLEND hash.")?;
            return workbench::submit_managed_mcp(&self.root, &self.id, request)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_begin_correction" {
            let request: crate::production::BeginCharacterCorrection =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid character Workbench correction arguments.")?;
            return crate::production::begin_character_correction(&self.root, &self.id, request)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "model_workbench_submit_correction" {
            let request: crate::production::SubmitCharacterWorkbench =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact character Workbench submission arguments.")?;
            return crate::production::submit_character_workbench(&self.root, &self.id, request)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_depth_view_revise" {
            let request:crate::production::DepthRevisionRequest=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use exact pending Depth and paired Color revision arguments.")?;
            return crate::production::revise_pending_depth(&self.root,&self.id,request);
        }
        if name == "guided_color_view_revise" {
            let request: crate::production::ColorRevisionRequest =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Use exact pending Color revision arguments.")?;
            return crate::production::revise_pending_color(&self.root, &self.id, request);
        }
        if name == "guided_color_view_stage" {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid color view staging arguments.")?;
            return crate::production::stage_color_view(&self.root, &self.id, request);
        }
        if name == "guided_surface_run" {
            let req: crate::production::CharacterSurfaceRun =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact native component preparation arguments.")?;
            return crate::production::run_character_surface(&self.root, &self.id, req)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_head_fit_run" {
            let req: crate::production::HeadFitMcpRequest =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact native head-fit arguments.")?;
            return crate::production::prepare_head_fit(&self.root, &self.id, req)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name=="blender_weight_repair" {
            let request:crate::production::WeightRepairMcp=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Supply the exact native Weight cleanup scope and explicit selected rows.")?;
            return crate::production::prepare_local_weight_edit(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name=="blender_weight_transfer" {
            let request:crate::production::WeightTransferMcp=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Supply the exact native Weight cleanup scope, target, donor and selected vertices.")?;
            return crate::production::prepare_weight_transfer(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_weight_prepare" {
            let req: crate::production::WeightPrepareMcp =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact native weight preparation arguments.")?;
            return crate::production::prepare_weight_candidate(&self.root, &self.id, req)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_export_prepare" {
            let request: crate::production::PrepareFinalRequest =
                serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid exact final Character export arguments.")?;
            return crate::production::prepare_final_candidate(&self.root, &self.id, request)
                .map_err(|error| error.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_view_batch_stage" {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid view batch staging arguments.")?;
            return crate::production::stage_views(&self.root, &self.id, request);
        }
        if matches!(name, "guided_view_history_list" | "guided_view_history_restore") {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Supply exact saved Color or Depth history arguments.")?;
            return crate::production::appearance_view_history_mcp(&self.root,&self.id,req,name=="guided_view_history_restore")
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if matches!(name, "guided_texture_reference_history_list" | "guided_texture_reference_history_restore") {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact native Texture Reference history arguments.")?;
            return crate::production::texture_reference_history_mcp(
                &self.root, &self.id, req, name == "guided_texture_reference_history_restore",
            ).map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_texture_reference_batch_stage" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native Texture Reference batch arguments.")?;
            return crate::production::stage_texture_reference_batch(&self.root,&self.id,req)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_texture_reference_image_stage" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native texture-reference staging arguments.")?;
            return crate::production::stage_texture_reference_image(&self.root, &self.id, req)
                .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"));
        }
        if name == "guided_manual_image_prompts_context" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native view prompt context arguments.")?;
            return crate::production::manual_view_prompt_context(&self.root, &self.id, req);
        }
        if name == "guided_manual_image_prompts_save" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native manual prompt save arguments.")?;
            return crate::production::save_manual_view_prompts(&self.root, &self.id, req);
        }
        if name == "guided_candidates_list" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native candidate history arguments.")?;
            return crate::production::list_guided_mesh_candidates(&self.root, &self.id, req);
        }
        if name == "guided_candidate_restore" {
            let req = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid exact native candidate restoration arguments.")?;
            return crate::production::restore_guided_mesh_candidate(&self.root, &self.id, req);
        }
        if name == "guided_mesh_slot_stage" {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid single mesh slot staging arguments.")?;
            return crate::production::stage_mesh_slot(&self.root, &self.id, request);
        }
        if name == "guided_texture_return_batch_stage" {
            let req:crate::production::TextureReturnBatch=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact Stage 10 partition and distinct scoped GLB inputs.")?;
            return crate::production::stage_texture_return_batch(&self.root,&self.id,req)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "guided_texture_return_stage" {
            let request: crate::production::TextureReturnStaging = serde_json::from_value(
                J::Object(args.clone()),
            )
            .map_err(|_| "Supply one exact texture group, partition, revision and inbox GLB.")?;
            return crate::production::stage_texture_return(&self.root, &self.id, request);
        }
        if name == "guided_mesh_pair_stage" {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid mesh pair staging arguments.")?;
            return crate::production::stage_mesh_pair(&self.root, &self.id, request);
        }
        if matches!(name, "guided_mesh_zip_list" | "guided_mesh_zip_stage") {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Invalid mesh ZIP arguments.")?;
            return if name == "guided_mesh_zip_list" {
                crate::production::list_mesh_zip(&self.root, &self.id, request)
            } else {
                crate::production::stage_mesh_zip(&self.root, &self.id, request)
            };
        }
        if name == "asset_register" {
            let request=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use one exact scoped inbox GLB, binary FBX, OBJ, glTF or single-model ZIP to create a new Prop or Modular Asset.")?;
            return crate::assets_catalog::registration::register(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name=="guided_rigged_join_prepare" {
            let req=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact Character revision, approved texture BLEND and complete mesh list.")?;
            return crate::production::rigged_join::prepare_character(&self.root,&self.id,req)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name=="blender_assembly_join" {
            let req=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Use the exact approved static Asset and complete mesh name list.")?;
            return crate::workspace::static_join::stage(&self.root,&self.id,req)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name=="blender_assembly_transform" {
            let req=serde_json::from_value(J::Object(args.clone()))
                .map_err(|_|"Pass the exact native static Asset and local leaf node transforms.")?;
            return crate::workspace::static_transform::stage(&self.root,&self.id,req)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if name == "artifact_register_version" {
            let request = serde_json::from_value(J::Object(args.clone()))
                .map_err(|_| "Use the exact Asset Current and one verified inbox GLB, binary FBX, OBJ or glTF with pinned sidecars, or single-model ZIP.")?;
            return crate::workspace::manual_versions::stage(&self.root,&self.id,request)
                .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if matches!(name,"checkpoint_create"|"checkpoint_list"|"checkpoint_restore") {
            use crate::workspace::checkpoints;
            if required(args,"projectId")?!=self.id {
                return Err("The requested project does not match this session.".into());
            }
            let id=required(args,"id")?;
            let owner=if crate::assets_catalog::valid_id(id) {"assets"}
                else if characters::valid_id(id) {"characters"}
                else {return Err("Supply one exact managed model card ID.".into());};
            let folder=self.root.join(owner).join(id);
            crate::viewer_inspect::check_card_path(&self.root,&self.id,id,&folder)?;
            return match name {
                "checkpoint_list" => {
                    let review=crate::viewer_inspect::review(&self.root,&folder)?;
                    if review.checkpoints().iter().any(|r|r.owner_id!=id) {
                        return Err("A checkpoint is owned by another model card.".into());
                    }
                    Ok(json!({"projectId":self.id,"ownerId":id,"checkpoints":review.checkpoints()}))
                }
                "checkpoint_create" => {
                    let slot=match required(args,"slot")? {
                        "current"=>checkpoints::StableSlot::Current,"previous"=>checkpoints::StableSlot::Previous,
                        _=>return Err("Choose the exact saved Current or Previous slot.".into()),
                    };
                    let (row,created)=checkpoints::create(&self.root,&self.id,id,&folder,slot,
                        required(args,"artifactId")?,required(args,"expectedCurrentSha256")?)?;
                    Ok(json!({"projectId":self.id,"ownerId":id,"checkpoint":row,"created":created}))
                }
                _=>{
                    let staged=checkpoints::restore(&self.root,&self.id,id,&folder,
                        required(args,"checkpointId")?,required(args,"expectedCurrentSha256")?)?;
                    Ok(json!({"projectId":self.id,"ownerId":id,"staged":staged,"approved":false}))
                }
            }.map_err(|e: String|e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
        }
        if matches!(name,"artifact_list_versions"|"artifact_get_manifest") {
            if required(args,"projectId")?!=self.id{
                return Err("The requested project does not match this session.".into());
            }
            if let Some(mode)=args.get("mode") {
                if mode.as_str()!=Some("character-stage"){return Err("Choose the exact Character production slot mode.".into());}
                let mut bound=args.clone();
                bound.remove("mode");
                let request=serde_json::from_value(J::Object(bound))
                    .map_err(|_|"Use the exact Character route, ordered sources, slot version, and SHA-256.")?;
                return crate::production::stage_artifact_read::read(&self.root,&self.id,request,name=="artifact_get_manifest");
            }
            if ["expectedRevision","expectedSourceSha256s","stageSlot","version"].iter().any(|key|args.contains_key(*key)){
                return Err("Use character-stage mode for native production slot arguments.".into());
            }
            let id=required(args,"id")?;
            let artifact=required(args,"artifactId")?;
            if name=="artifact_list_versions"{
                let (query,offset,limit)=page(args)?;
                return crate::viewer_inspect::native_asset_family(&self.root,&self.id,id,artifact,&query,offset,limit);
            }
            let slot=crate::viewer_inspect::ManifestSlot::parse(required(args,"slot")?)
                .ok_or("Choose the exact saved Asset Review slot.")?;
            let verify_original=match args.get("verifyOriginalSource"){
                None=>false,
                Some(J::Bool(value))=>*value,
                Some(_)=>return Err("verifyOriginalSource must be a boolean.".into()),
            };
            return crate::viewer_inspect::native_asset_manifest(&self.root,&self.id,id,slot,artifact,verify_original);
        }
        if matches!(name, "review_list_versions" | "review_get_manifest") {
            if required(args, "projectId")? != self.id {
                return Err("The requested project does not match this session.".into());
            }
            let (real, info) = projects::inspect_project(&self.root)
                .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
            if real != self.root || info.id != self.id {
                return Err("The MCP project has changed. Reconnect.".into());
            }
            let id = required(args, "id")?;
            return if name == "review_list_versions" {
                crate::viewer_inspect::list_versions(&self.root, &self.id, id)
            } else {
                let slot = crate::viewer_inspect::ManifestSlot::parse(required(args, "slot")?)
                    .ok_or("Choose current, candidate, previous, or archived.")?;
                crate::viewer_inspect::get_manifest(
                    &self.root,
                    &self.id,
                    id,
                    slot,
                    required(args, "expectedSha256")?,
                )
            };
        }
        // Re-check the marker on every call; never route a stale connection to
        // a different project that later appeared at the same path.
        let (real, info) = projects::inspect_project(&self.root)?;
        if real != self.root || info.id != self.id {
            return Err("The MCP project has changed. Reconnect.".into());
        }
        match name {
            "mcp_diagnostics_get" | "storage_layout_status" | "storage_audit" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                if name == "mcp_diagnostics_get" {
                    return Ok(json!({"projectId":self.id,"server":"ready","transport":"stdio",
                        "scope":"verified-for-this-request","currentClient":"unknown",
                        "toolsListDelivery":"unknown","workflow":"not requested"}));
                }
                let character = match required(args, "kind")? {
                    "project" if !args.contains_key("id") => None,
                    "character" => {
                        let id = required(args, "id")?;
                        Some(characters::Catalog::open(&self.root)
                            .map_err(|_|"Cannot read the scoped Character catalog.")?.get(id)
                            .ok_or("No active Character has that exact ID.")?.clone())
                    }
                    _ => return Err("Choose the scoped project alone or one exact active Character ID.".into()),
                };
                let owner = character.as_ref().map(|c| c.id.as_str()).unwrap_or(&self.id);
                let kind = if character.is_some() { "character" } else { "project" };
                if name == "storage_layout_status" {
                    let paths = if character.is_some() {
                        let prefix = format!("characters/{owner}");
                        json!({"root":prefix,"references":format!("{prefix}/references"),
                            "modelObjects":format!("{prefix}/objects"),
                            "productionFiles":format!("{prefix}/{}", crate::production::FILES),
                            "workflow":format!("{prefix}/{}", crate::production::INDEX),
                            "review":format!("{prefix}/review.json")})
                    } else {
                        json!({"root":".","project":projects::PROJECT,"characterCatalog":characters::INDEX,
                            "characters":"characters","assets":"assets","galleryMedia":"gallery-media",
                            "imageIntake":"production-image-inbox","modelIntake":"production-model-inbox",
                            "unityEvidenceIntake":"unity-evidence-inbox"})
                    };
                    return Ok(json!({"projectId":self.id,"kind":kind,"ownerId":owner,
                        "layout":"native-project","paths":paths,"existenceChecked":false,
                        "migrationAvailable":false}));
                }
                let max = args.get("maxEntries").map(|v|
                    v.as_u64().and_then(|n|usize::try_from(n).ok())
                        .filter(|n|(1..=100).contains(n))
                        .ok_or("Choose a whole storage audit limit from 1 to 100.")
                ).transpose()?;
                let offset = args.get("offset").map(|v|
                    v.as_u64().and_then(|n|usize::try_from(n).ok())
                        .filter(|n|*n<=32_000)
                        .ok_or("Choose a nonnegative whole storage audit offset up to 32000.")
                ).transpose()?.unwrap_or(0);
                let owner = owner.to_owned();
                let report = projects::storage_audit(&self.root, character, max, offset)
                    .map_err(|_| "Native registered storage is missing, unsafe, or invalid. Nothing was changed.")?;
                return Ok(json!({"projectId":self.id,"kind":kind,"ownerId":owner,"audit":report}));
            }
            "asset_job_update" => {
                if args.contains_key("stage") || args.contains_key("expectedStage") {
                    let request = serde_json::from_value(J::Object(args.clone())).map_err(
                        |_| "Provide only an explicit adjacent stage transition.",
                    )?;
                    return crate::asset_studio_jobs::update_stage(&self.root, &self.id, request)
                        .map_err(|error| {
                            error.replace(self.root.to_string_lossy().as_ref(), "<project>")
                        });
                }
                if args.contains_key("sourceGallery") {
                    let request = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Provide only the exact Gallery source and, for replacement, the current replaceSourceSha256.")?;
                    return crate::asset_studio_jobs::attach_gallery(&self.root, &self.id, request)
                        .map_err(|error| {
                            error.replace(self.root.to_string_lossy().as_ref(), "<project>")
                        });
                }
                if args.contains_key("sourceCrop") {
                    if ["name", "target", "inclusions", "exclusions", "dimensions"]
                        .iter()
                        .any(|key| args.contains_key(*key))
                    {
                        return Err("Submit sourceCrop separately from brief changes.".into());
                    }
                    let request = serde_json::from_value(J::Object(args.clone()))
                        .map_err(|_| "Invalid Asset Studio Source crop arguments.")?;
                    return crate::asset_studio_jobs::update_crop(&self.root, &self.id, request)
                        .map_err(|error| {
                            error.replace(self.root.to_string_lossy().as_ref(), "<project>")
                        });
                }
                if args.values().any(J::is_null) {
                    return Err("Omit unchanged fields rather than sending null.".into());
                }
                let request = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid Asset Studio Source brief arguments.")?;
                return crate::asset_studio_jobs::update_brief(&self.root, &self.id, request)
                    .map_err(|error| {
                        error.replace(self.root.to_string_lossy().as_ref(), "<project>")
                    });
            }
            "asset_job_create" => {
                let request = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_| "Invalid Asset Studio draft arguments.")?;
                return crate::asset_studio_jobs::create(&self.root, &self.id, request);
            }
            "asset_job_catalog_submit" => {
                let request = serde_json::from_value(J::Object(args.clone()))
                    .map_err(|error| format!("Invalid catalog proposal arguments: {error}"))?;
                return crate::asset_studio_jobs::catalog::submit(&self.root, &self.id, request);
            }
            "asset_job_list" | "asset_job_get" | "asset_job_validate" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let asset_id = str_arg(args, "assetId")?;
                if name == "asset_job_list" {
                    let (query, offset, limit) = page(args)?;
                    if limit > 100 {
                        return Err("limit must be 1–100 for asset jobs.".into());
                    }
                    if let Some(mode) = str_arg(args, "mode")? {
                        if asset_id.is_some() {
                            return Err(
                                "Asset Studio draft mode does not take a manual Prop assetId."
                                    .into(),
                            );
                        }
                        let mode = serde_json::from_value(J::String(mode.to_owned()))
                            .map_err(|_| "Choose composite or prop-set.")?;
                        return crate::asset_studio_jobs::list(
                            &self.root, &self.id, mode, &query, offset, limit,
                        );
                    }
                    return crate::asset_job_queries::list(
                        &self.root, &self.id, asset_id, &query, offset, limit,
                    );
                }
                let id = required(args, "id")?;
                if name == "asset_job_get"
                    && let Some(target) = args.get("promptTarget")
                {
                    if asset_id.is_some() || !crate::asset_studio_jobs::valid_id(id) {
                        return Err("promptTarget needs an exact native Asset Studio draft, without assetId.".into());
                    }
                    let target = serde_json::from_value(target.clone()).map_err(|_| {
                        if target.get("mode").is_some() {
                            "Supply mode:'batch' and an exact itemId and role for promptTarget."
                        } else {
                            "Supply an exact itemId and image:front role for promptTarget."
                        }
                    })?;
                    return crate::asset_studio_jobs::get_detail(
                        &self.root,
                        &self.id,
                        id,
                        Some(target),
                    );
                }
                if name == "asset_job_get" && crate::asset_studio_jobs::valid_id(id) {
                    if asset_id.is_some() {
                        return Err(
                            "Do not use a manual Prop assetId to open an Asset Studio draft."
                                .into(),
                        );
                    }
                    return crate::asset_studio_jobs::get(&self.root, &self.id, id);
                }
                if name == "asset_job_validate" && crate::asset_studio_jobs::valid_id(id) {
                    if asset_id.is_some() {
                        return Err(
                            "Do not use a manual Prop assetId to validate an Asset Studio draft."
                                .into(),
                        );
                    }
                    let state =
                        crate::asset_studio_jobs::assembly::validate(&self.root, &self.id, id)?;
                    return serde_json::to_value(state)
                        .map_err(|_| "Cannot encode Assembly readiness.".into());
                }
                return crate::asset_job_queries::get(
                    &self.root,
                    &self.id,
                    required(args, "assetId")?,
                    id,
                    name == "asset_job_validate",
                );
            }
            "texture_annotation_list" | "texture_annotation_get" | "texture_annotation_prepare_repair" => {
                if name=="texture_annotation_prepare_repair" && args.get("characterId").is_some(){
                    let q=serde_json::from_value::<crate::production::registered_masked_request::PrepareCharacterMasked>(J::Object(args.clone()))
                        .map_err(|_|"Use the exact saved Character brush draft, current source and defect note.".to_string())?;
                    return crate::production::registered_masked_request::prepare_character_masked(&self.root,&self.id,q)
                        .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
                }
                if name!="texture_annotation_prepare_repair" && args.get("characterId").is_some(){
                    let q=serde_json::from_value::<crate::production::character_brush_book::CharacterBrushQuery>(J::Object(args.clone()))
                        .map_err(|_|"Pass the exact Character brush draft scope.".to_string())?;
                    if (name=="texture_annotation_get")!=q.draft_sha256.is_some(){
                        return Err("Read one Character brush draft using its exact draftSha256 from the list.".into());
                    }
                    return crate::production::character_brush_book::read_drafts(&self.root,&self.id,q)
                        .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
                }
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let slot = crate::workspace::Slot::parse(required(args, "slot")?)
                    .filter(|s| {
                        matches!(
                            s,
                            crate::workspace::Slot::Current | crate::workspace::Slot::Candidate
                        )
                    })
                    .ok_or("Choose current or candidate.")?;
                let request = crate::workbench_asset::Request {
                    root: self.root.clone(),
                    asset: required(args, "assetId")?.to_owned(),
                    slot,
                    digest: required(args, "expectedSha256")?.to_owned(),
                };
                if name == "texture_annotation_prepare_repair" {
                    return crate::workbench_asset_notes::prepare_saved_pixel_request(request,&self.id,
                        int_arg(args,"noteId")?.ok_or("noteId is required.")?,
                        required(args,"expectedNoteSha256")?)
                        .map_err(|e| e.replace(self.root.to_string_lossy().as_ref(),"<project>"));
                }
                if name == "texture_annotation_get" {
                    return crate::workbench_asset_notes::get_saved_pixel_note(
                        request, &self.id, int_arg(args, "noteId")?.ok_or("noteId is required.")?,
                    );
                }
                return crate::workbench_asset_notes::list_saved_pixel_notes(
                    request,
                    &self.id,
                    int_arg(args, "offset")?.unwrap_or(0) as usize,
                    int_arg(args, "limit")?.unwrap_or(32) as usize,
                );
            }
            "viewer_inspect" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let slot = crate::workspace::Slot::parse(required(args, "slot")?)
                    .ok_or("Choose current, candidate, or previous.")?;
                return crate::viewer_inspect::inspect(
                    &self.root,
                    &self.id,
                    required(args, "id")?,
                    slot,
                    required(args, "expectedSha256")?,
                );
            }
            "guided_character_create" => {
                if args.keys().any(|key| !matches!(
                    key.as_str(), "projectId" | "name" | "description" | "idempotencyKey"
                )) {
                    return Err("Supply only the project, name, optional description, and creation key.".into());
                }
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let key = creation_key(args, "native-character-create")?
                    .ok_or("An explicit Character creation key is required.")?;
                let receipt = format!("{:x}", Sha256::digest(key.as_bytes()));
                let (card, created) = characters::Catalog::create_scoped(
                    &self.root, &self.id, required(args, "name")?,
                    str_arg(args, "description")?, &receipt,
                ).map_err(|e| e.replace(self.root.to_string_lossy().as_ref(), "<project>"))?;
                return Ok(json!({
                    "projectId":self.id,"created":created,
                    "character":{"id":card.id,"name":card.name,"description":card.description,"stage":card.stage},
                    "workflowTool":"guided_workflow_get"
                }));
            }
            "guided_workflow_get" | "guided_next_actions_get" => {
                let catalog = characters::Catalog::open(&self.root)?;
                let ch = catalog
                    .get(required(args, "id")?)
                    .ok_or("Character not found in this project.")?;
                let route = crate::production::Route::open(&ch.path(&self.root))?;
                let references = ch
                    .references
                    .iter()
                    .map(|r| r.digest().to_owned())
                    .collect::<Vec<_>>();
                let pending = crate::production::STEPS.get(route.completed);
                let mut out = json!({
                    "projectId":self.id,"characterId":ch.id,"revision":route.revision,"completed":route.completed,
                    "implementedStages":crate::production::IMPLEMENTED,
                    "sourceChanged":route.check_source(&references).is_err(),
                    "riggedJoinPreviews":route.rigged_join_previews(),
                    "next":pending.map(|(key,label,owner)|json!({
                        "key":key,"label":label,"owner":owner,
                        "available":route.completed<crate::production::IMPLEMENTED,
                        "missingSlots":route.stage_slots(route.completed).iter().filter(|s|route.get(**s).is_none()).map(|s|s.key()).collect::<Vec<_>>(),
                        "missingSlotLabels":route.stage_slots(route.completed).iter().filter(|s|route.get(**s).is_none()).map(|s|route.slot_label(*s)).collect::<Vec<_>>(),
                        "componentCount":route.component_count(),
                        "partitionReady":route.group_run().is_some(),
                        "assemblyReady":route.assembly().is_some(),
                        "fitCandidateReady":route.fitted().is_some(),
                        "fitApproved":route.completed>9 && route.fitted().is_some(),
                        "rigSource":route.rig_source().map(|r|json!({"fbxSha256":r.mesh.sha256,"geometrySha256":r.geometry.sha256,
                           "surfaceSha256":r.surface.sha256,"triangles":r.triangles,"groups":r.groups})),
                        "rigHandoff":route.rig_handoff_receipt().map(|r|json!({"sha256":r.sha256,"submitted":false})),
                        "returnedRig":route.returned_rig().map(|r|json!({"inputSha256":r.input.sha256,
                           "blendSha256":r.model.sha256,"auditSha256":r.proof.sha256,"bones":r.bones,
                           "weightedVertices":r.weighted_vertices,"triangles":r.triangles,"approved":route.completed>12,
                           "deformationQualityVerified":false})),
                        "textureSlots":route.texture_targets().map(|t|t.len()),
                        "textureCandidate":route.texture_candidate().map(|c|json!({"modelSha256":c.model.sha256,
                           "auditSha256":c.report.sha256,"replacedMap":c.target.is_some(),"approved":route.completed>13})),
                        "weightCandidate":route.weight_candidate().map(|w|json!({"modelSha256":w.model.sha256,
                           "auditSha256":w.report.sha256,"changedVertices":w.changed_vertices,"maxInfluences":w.after_max,
                           "approved":route.completed>14,"deformationQualityVerified":false})),
                        "needsReference":route.completed==0&&references.is_empty()
                    }))
                });
                if args.get("includeFinalDeliveries").map(|value| value.as_bool()
                    .ok_or("includeFinalDeliveries must be a boolean.")).transpose()?.unwrap_or(false)
                {
                    let rows=crate::production::final_deliveries(&self.root,&self.id,&ch.id)?;
                    out["finalDeliveries"]=json!(rows.iter().map(|row|row.recovery_metadata()).collect::<Vec<_>>());
                    if route.completed==16 && route.check_source(&references).is_ok()
                        && let Some(final_model)=route.final_candidate()
                    {
                        out["currentFinalDelivery"]=json!({
                            "expectedRevision":route.revision,"finalGlbSha256":final_model.glb.sha256,
                            "stage":"approved-final","availability":"verify-on-copy"
                        });
                    }
                }
                if route.completed == 1 && route.check_source(&references).is_ok() {
                    out["viewBatchReturn"] = json!({
                        "expectedSourceSha256s":references,
                        "emptySlots": route.stage_slots(1).into_iter()
                            .filter(|s| route.get(*s).is_none())
                            .map(|s| s.key()).collect::<Vec<_>>(),
                        "maxItems":crate::production::VIEW_BATCH_ITEMS,
                        "maxInputBytes":crate::production::VIEW_BATCH_BYTES,
                    });
                    out["manualColorPromptContext"] = json!({
                        "id":ch.id,"expectedSourceSha256s":references,
                        "contextTool":"guided_manual_image_prompts_context",
                        "saveTool":"guided_manual_image_prompts_save",
                    });
                    out["manualDepthPromptContext"] = json!({
                        "id":ch.id,"expectedSourceSha256s":references,"purpose":"depth",
                        "contextTool":"guided_manual_image_prompts_context",
                        "saveTool":"guided_manual_image_prompts_save",
                    });
                    let targets = crate::production::pending_color_revision_targets(&route);
                    if !targets.is_empty() {
                        out["colorViewRevision"] = json!({
                            "tool":"guided_color_view_revise","projectId":self.id,"characterId":ch.id,
                            "expectedRevision":route.revision,"expectedSourceSha256s":references,
                            "targets":targets,"byteVerification":"notChecked"
                        });
                    }
                    let targets=crate::production::pending_depth_revision_targets(&route);
                    if !targets.is_empty(){
                        out["depthViewRevision"]=json!({"tool":"guided_depth_view_revise","projectId":self.id,
                            "characterId":ch.id,"expectedRevision":route.revision,"expectedSourceSha256s":references,
                            "targets":targets,"byteVerification":"notChecked"});
                    }
                    out["colorViewReturn"] = json!({
                        "expectedSourceSha256s":references,
                        "emptySlots": route.stage_slots(1).into_iter()
                            .filter(|s| matches!(s, crate::production::Slot::View(_, _, false)) && route.get(*s).is_none())
                            .map(|s| s.key()).collect::<Vec<_>>(),
                    });
                }
                if route.check_source(&references).is_ok()
                    && let Some(inputs) = crate::production::early_handoff_slots(route.completed)
                {
                    out["earlyHandoffInspection"] = json!({
                        "tool":"guided_handoff_inspect","byteVerification":"notChecked",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision},
                        "requiredSlots":inputs.into_iter().map(crate::production::Slot::key).collect::<Vec<_>>(),
                    });
                }
                if route.completed == 8
                    && route.check_source(&references).is_ok()
                    && let Some(groups) = route.group_run()
                {
                    let corrections=route.texture_correction_mcp_rows();
                    if !corrections.is_empty() { out["textureImageCorrections"]=json!(corrections); }
                    out["textureCorrectionPrepare"]=json!({
                        "tool":"guided_correction_submit","projectId":self.id,"characterId":ch.id,
                        "expectedRevision":route.revision,"expectedSourceSha256s":references,
                        "expectedPartitionSha256":groups.manifest.sha256,
                        "acceptedSlots":route.stage_slots(8).into_iter().filter_map(|slot|{
                            let crate::production::Slot::Texture(index,_)=slot else {return None;};
                            let group=groups.groups.get(index as usize)?;
                            route.texture_accepted(slot).then(||route.get(slot).map(|a|json!({
                                "slot":slot.key(),"textureGroup":group.id,"expectedApprovedSha256":a.sha256
                            }))).flatten()
                        }).collect::<Vec<_>>(),
                    });
                    out["manualTexturePromptContext"] = json!({
                        "id":ch.id,"expectedSourceSha256s":references,"purpose":"texture-reference",
                        "groupIds":groups.groups.iter().map(|g| &g.id).collect::<Vec<_>>(),
                        "contextTool":"guided_manual_image_prompts_context",
                        "saveTool":"guided_manual_image_prompts_save",
                    });
                }
                if let Some(options) = crate::production::mesh_slot_options(&route, &references) {
                    out["meshSlotReturn"] = options;
                    out["meshCandidateHistory"] = json!({
                        "id":ch.id,"expectedSourceSha256s":references,
                        "slots":route.stage_slots(route.completed).iter().map(|s|s.key()).collect::<Vec<_>>(),
                        "listTool":"guided_candidates_list","restoreTool":"guided_candidate_restore",
                    });
                }
                if matches!(route.completed, 4 | 6) && route.check_source(&references).is_ok() {
                    let slots = route.stage_slots(route.completed);
                    let empty_slots = slots
                        .iter()
                        .filter(|s| route.get(**s).is_none())
                        .map(|s| s.key())
                        .collect::<Vec<_>>();
                    out["meshPairReturn"] = json!({
                        "expectedSourceSha256s":references,
                        "bothSlotsEmpty":empty_slots.len() == slots.len(),
                        "expectedStage":crate::production::STEPS[route.completed].0,
                        "emptySlots":empty_slots,
                        "maxInputBytes":crate::production::MESH_PAIR_BYTES,
                        "formatPairs":[["glb","glb"],["fbx","glb"],["glb","fbx"],["fbx","fbx"],["obj","glb"],["glb","obj"],["obj","obj"],["obj","fbx"],["fbx","obj"]],
                    });
                }
                if route.check_source(&references).is_ok()
                    && let Some(id) = route.character_workbench_source_id()
                {
                    out["characterWorkbenchContext"] = json!({
                        "tool":"model_workbench_get_context","slot":"rigged-model",
                        "byteVerification":"notChecked",
                        "arguments":{"projectId":self.id,"id":ch.id,
                                     "expectedRevision":route.revision,"artifactId":id},
                    });
                }
                if route.check_source(&references).is_ok()
                    && let Some(model) = route.saved_preview_source()
                {
                    out["savedPreviewStatus"] = json!({
                        "tool":"guided_asset_preview_status","byteVerification":"notChecked",
                        "arguments":{"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"artifactId":model.sha256},
                    });
                }
                if route.check_source(&references).is_ok()
                    && let Some((model,preview))=route.saved_rig_preview_retry_pins() {
                    out["savedPreviewRetry"]=json!({"tool":"guided_asset_preview_retry",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "artifactId":model,"expectedPreviewSha256":preview},
                        "onlyRestoresMissingExactPreview":true});
                }
                if route.check_source(&references).is_ok()
                    && let Some((model,preview))=route.saved_texture_preview_retry_pins() {
                    out["savedTexturePreviewRetry"]=json!({"tool":"guided_asset_preview_retry",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "artifactId":model,"expectedPreviewSha256":preview},
                        "onlyRestoresMissingExactPreview":true});
                }
                if route.check_source(&references).is_ok()
                    && let Some((model,preview))=route.saved_weight_preview_retry_pins() {
                    out["savedWeightPreviewRetry"]=json!({"tool":"guided_asset_preview_retry",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "artifactId":model,"expectedPreviewSha256":preview},
                        "onlyRestoresMissingExactPreview":true});
                }
                if route.check_source(&references).is_ok()
                    && let Some((model,report,preview))=route.saved_weight_reaudit_pins() {
                    out["savedWeightReaudit"]=json!({"tool":"guided_validate",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "stepKey":"weight-cleanup","expectedWeightModelSha256":model.sha256,
                            "expectedWeightAuditSha256":report.sha256,"expectedPreviewSha256":preview.sha256},
                        "startsLocalBlender":true,"writesProject":false});
                }
                if route.check_source(&references).is_ok()
                    && let Some((master,glb,report))=route.final_reaudit_pins() {
                    out["savedFinalReaudit"]=json!({"tool":"guided_validate",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "stepKey":"finish","expectedMasterSha256":master.sha256,
                            "expectedFinalGlbSha256":glb.sha256,"expectedFinalAuditSha256":report.sha256},
                        "startsLocalBlender":true,"writesProject":false});
                }
                if route.completed == 0 && !references.is_empty() && route.check_source(&references).is_ok() {
                    out["savedSourceContextRead"] = json!({"tool":"guided_context_get",
                        "arguments":{"projectId":self.id,"characterId":ch.id,"expectedRevision":route.revision,
                            "expectedSourceSha256s":references},
                        "startsCodex":false,"createsContext":false});
                }
                if route.check_source(&references).is_ok() {
                    out["localSessionBindingStatus"]=json!({"tool":"guided_session_binding_get",
                        "arguments":{"projectId":self.id,"characterId":ch.id,"expectedRevision":route.revision,
                            "expectedSourceSha256s":references},
                        "providerVerified":false,"startsCodex":false});
                }
                if route.check_source(&references).is_ok()
                    && let Some(model) = route.material_evidence_source()
                {
                    out["materialAuditEvidence"] = json!({
                        "tool":"guided_material_audit","byteVerification":"notChecked",
                        "arguments":{"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"artifactId":model.sha256},
                    });
                }
                if route.check_source(&references).is_ok() {
                    if name == "guided_workflow_get"
                        && let Some((segmented, inventory)) = route.surface_group_prepare_pins()
                    {
                        let mut arguments=json!({"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"expectedSegmented":segmented});
                        if let Some(sha) = inventory {
                            arguments["expectedInventorySha256"] = json!(sha);
                        }
                        out["componentPreparation"] = json!({
                            "tool":"guided_surface_run",
                            "mode":if inventory.is_some() {"prepare-groups"} else {"inventory"},
                            "commonArguments":arguments,"byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    out["componentInventory"] = json!({
                        "tool":"guided_components_list",
                        "arguments":{"projectId":self.id,"id":ch.id,"expectedRevision":route.revision},
                        "recordedCount":route.component_count(),"byteVerification":"notChecked",
                    });
                }
                if route.completed == 8
                    && route.check_source(&references).is_ok()
                    && let Some(run) = route.group_run()
                {
                    out["textureHandoffInspection"] = json!({
                        "tool":"guided_handoff_inspect","prepareTool":"guided_handoff_prepare",
                        "byteVerification":"notChecked",
                        "groupKeys":run.groups.iter().map(|g| &g.id).collect::<Vec<_>>(),
                        "batchInspectionArguments":{"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"expectedPartitionSha256":run.manifest.sha256,"allGroups":true},
                        "batchPreparationArguments":{"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"expectedPartitionSha256":run.manifest.sha256,"allGroups":true},
                        "commonArguments":{"projectId":self.id,"id":ch.id,
                            "expectedRevision":route.revision,"expectedPartitionSha256":run.manifest.sha256},
                    });
                }
                // Available even after the last stage, where 'next' is null.
                out["savedRigHandoff"] = route.rig_handoff_receipt().map_or(J::Null, |r| {
                    json!({
                        "receiptSha256":r.sha256, "byteVerification":"notChecked",
                    })
                });
                out["savedRigReturn"] = route.returned_rig().map_or(J::Null, |r| {
                    json!({
                        "auditSha256":r.proof.sha256, "byteVerification":"notChecked",
                        "reviewApproved":route.completed > 12, "deformationQualityVerified":false,
                    })
                });
                out["finalCandidate"] = json!(route.final_candidate().map(|c| json!({
                    "glbSha256":c.glb.sha256,"auditSha256":c.report.sha256,"triangles":c.triangles,
                    "bones":c.bones,"checkedClips":c.checked_clips,"sampledFrames":c.sampled_frames,
                    "approved":route.completed==16,"unityImportVerified":false
                })));
                if name == "guided_workflow_get" {
                    if route.completed == 11 && route.check_source(&references).is_ok()
                        && let Some(source) = route.rig_source()
                    {
                        out["rigHandoffPrepare"] = json!({
                            "tool":"guided_rig_handoff_prepare",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedFbxSha256":source.mesh.sha256},
                            "byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    if route.completed == 11 && route.check_source(&references).is_ok()
                        && let Some(receipt) = route.rig_handoff_receipt()
                    {
                        out["rigHandoffArchivePrepare"] = json!({
                            "tool":"guided_handoff_archive_prepare",
                            "arguments":{"mode":"manual-rig-archive","projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedReceiptSha256":receipt.sha256},
                            "byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    if route.check_source(&references).is_ok()
                        && let Some(filing) = route.rig_return_filing_pins()
                    {
                        out["rigReturnFiling"] = json!({
                            "tool":"guided_rig_return_stage",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,
                                "expectedHandoffSha256":filing["expectedHandoffSha256"]},
                            "inbox":filing["inbox"],"relativePathExample":filing["relativePathExample"],
                            "maxInputBytes":filing["maxInputBytes"],"currentFbxSha256":filing["currentFbxSha256"],
                            "byteVerification":"notCheckedUntilFiling",
                        });
                    }
                    if route.completed == 12 && route.check_source(&references).is_ok()
                        && let Some(mapping) = route.rig_restoration()
                    {
                        out["rigReturnAuditPrepare"] = json!({
                            "tool":"guided_validate",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"stepKey":"receive-rig",
                                "expectedMappingSha256":mapping.proof.sha256},
                            "byteVerification":"notCheckedUntilAudit",
                        });
                    }
                    if route.completed == 12 && route.returned_rig().is_none()
                        && route.check_source(&references).is_ok()
                        && let (Some(raw), Some(handoff)) = (route.staged_rig_fbx(), route.rig_handoff_receipt())
                    {
                        out["rigMaterialRestoration"] = json!({
                            "tool":"guided_surface_run","mode":"restore-rig-materials",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedRigReturnSha256":raw.sha256,
                                "expectedHandoffSha256":handoff.sha256},
                            "savedMappingSha256":route.rig_restoration().map(|r| &r.proof.sha256),
                            "byteVerification":"notCheckedUntilRestoration",
                        });
                    }
                    if route.completed == 10 && route.check_source(&references).is_ok()
                        && let Some(fit) = route.fitted()
                    {
                        out["rigSourcePreparation"] = json!({
                            "tool":"guided_surface_run","mode":"rig-source",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedFitSha256":fit.model.sha256},
                            "byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    if route.check_source(&references).is_ok()
                        && let Ok((partition, returns)) = route.surface_assembly_prepare_pins()
                    {
                        let returns = returns.into_iter().map(|(group, sha256)| {
                            json!({"group":group,"sha256":sha256})
                        }).collect::<Vec<_>>();
                        out["assemblyPreparation"] = json!({
                            "tool":"guided_surface_run","mode":"assemble-returns",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedPartitionSha256":partition,
                                "expectedReturns":returns},
                            "byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    if route.completed == 9 && route.assembly_accepted()
                        && let Some(assembly) = route.assembly()
                        && route.check_source(&references).is_ok()
                    {
                        out["headFitPrepare"] = json!({
                            "tool":"guided_head_fit_run",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedAssemblySha256":assembly.model.sha256},
                            "currentCandidateSha256":route.fitted().map(|f| &f.model.sha256),
                            "byteVerification":"notCheckedUntilPreparation",
                        });
                    }
                    if route.check_source(&references).is_ok()
                        && let Some((texture,png,_))=route.saved_texture_reaudit_pins() {
                        out["savedTextureReaudit"]=json!({"tool":"guided_validate","arguments":{
                            "projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "stepKey":"texture-repair","choice":"reaudit","expectedTextureModelSha256":texture.model.sha256,
                            "expectedTextureAuditSha256":texture.report.sha256,
                            "expectedPreviewSha256":texture.preview.sha256,"expectedMapSha256":png.sha256
                        },"byteVerification":"notCheckedUntilAudit"});
                    }
                    if route.check_source(&references).is_ok()
                        && let Some(args)=route.scoped_workbench_reaudit_args(&self.root,&self.id,&ch.id) {
                        out["savedScopedWorkbenchReaudit"]=json!({"tool":"guided_validate",
                            "arguments":args,"byteVerification":"notCheckedUntilAudit"});
                    }
                    if route.check_source(&references).is_ok()
                        && let Some((model,audit,preview))=route.saved_workbench_reaudit_pins(&ch.path(&self.root)) {
                        out["savedWorkbenchReaudit"]=json!({"tool":"guided_validate","arguments":{
                            "projectId":self.id,"id":ch.id,"expectedRevision":route.revision,
                            "stepKey":"texture-repair","choice":"reaudit-workbench","expectedTextureModelSha256":model.sha256,
                            "expectedTextureAuditSha256":audit.sha256,"expectedPreviewSha256":preview.sha256
                        },"byteVerification":"notCheckedUntilAudit"});
                    }
                    if route.check_source(&references).is_ok()
                        && let Some(base_sha) = route.texture_keep_prepare_pin()
                    {
                        out["textureKeepPrepare"] = json!({
                            "tool":"guided_validate",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"stepKey":"texture-repair",
                                "expectedTextureBaseSha256":base_sha},
                            "choiceRequired":"keep","byteVerification":"notCheckedUntilAudit",
                        });
                    }
                    if route.completed == 14 && route.weight_candidate().is_none()
                        && route.check_source(&references).is_ok()
                        && let Some(id) = route.joined_weight_audit()
                    {
                        out["weightInput"] = json!({"kind":"joined-rig","auditSha256":id,
                            "cleanup":"native-only","byteVerification":"notCheckedUntilPreparation"});
                    }
                    if route.completed == 14 && route.weight_candidate().is_none()
                        && route.joined_weight_audit().is_none()
                        && route.check_source(&references).is_ok()
                        && let Some(texture) = route.texture_candidate()
                    {
                        out["weightPrepare"] = json!({
                            "tool":"guided_weight_prepare",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedTextureMasterSha256":texture.model.sha256},
                            "choices":["keep","cap"],"byteVerification":"notCheckedUntilPreparation",
                        });
                        if route.returned_rig().is_some_and(|r|r.max_influences<=4) {
                            out["weightRepairPrepare"]=json!({"tool":"blender_weight_repair",
                                "commonArguments":{"projectId":self.id,"characterId":ch.id,
                                    "expectedRevision":route.revision,"targetSha":texture.model.sha256},
                                "explicitEvidenceRequired":["object","targetVertexCount","topologySha","allowedGroups","rows"],
                                "byteVerification":"notCheckedUntilPreparation","deformationQualityVerified":false,
                            });
                        }
                        if let Some(donor)=route.returned_rig()
                            && donor.model.sha256!=texture.model.sha256 && donor.max_influences<=4 {
                            out["weightTransferPrepare"]=json!({"tool":"blender_weight_transfer",
                                "commonArguments":{"projectId":self.id,"characterId":ch.id,
                                    "expectedRevision":route.revision,"targetSha":texture.model.sha256,
                                    "donorSha":donor.model.sha256},
                                "explicitEvidenceRequired":["targetObject","donorObject","targetVertexCount",
                                    "topologySha","groups","selection","maximumDistance"],
                                "byteVerification":"notCheckedUntilPreparation",
                                "deformationQualityVerified":false,
                            });
                        }
                    }
                    if route.completed == 15 && route.final_candidate().is_none()
                        && let Some(weights) = route.weight_candidate()
                        && route.check_source(&references).is_ok()
                    {
                        out["finalExportPrepare"] = json!({
                            "tool":"guided_export_prepare",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedMasterSha256":weights.model.sha256},
                            "byteVerification":"notCheckedUntilPreparation","reviewApproved":false
                        });
                    }
                    if route.completed == 13 && route.pending_character_correction().is_none()
                        && let Some(model) = route.accepted_character_correction().map(|c| &c.model)
                            .or_else(|| route.returned_rig().map(|r| &r.model))
                        && route.check_source(&references).is_ok()
                    {
                        out["uvRegionMask"] = json!({
                            "tool":"blender_uv_surface",
                            "commonArguments":{"mode":"mask","projectId":self.id,"characterId":ch.id,
                                "expectedRevision":route.revision,"expectedBlendSha256":model.sha256},
                        });
                        out["uvSurfaceCapture"] = json!({
                            "tool":"blender_uv_surface",
                            "commonArguments":{"mode":"capture","projectId":self.id,"characterId":ch.id,
                                "expectedRevision":route.revision,"expectedBlendSha256":model.sha256},
                        });
                        out["uvSurfaceRestore"] = json!({
                            "tool":"blender_uv_surface",
                            "requiredSnapshot":"Use an exact saved snapshot ID from capture.",
                            "commonArguments":{"mode":"restore","projectId":self.id,"characterId":ch.id,
                                "expectedRevision":route.revision,"expectedBlendSha256":model.sha256},
                            "candidateOnly":true,
                        });
                    }
                    if route.completed == 0
                        && crate::production::Route::open_character_source(&self.root, &ch.id)
                            .is_ok_and(|current| current == route)
                        && characters::check_link_target(&self.root, &ch.id)
                            .is_ok_and(|live| live.get(&ch.id) == Some(ch))
                    {
                        out["sourceAttachment"] = json!({
                            "tool":"guided_source_add", "galleryLookup":"reference_list",
                            "commonArguments":{"projectId":self.id,"id":ch.id,
                                "expectedRevision":route.revision,"expectedSourceSha256s":references},
                            "maxReferences":40,
                        });
                    }
                    if let Some(staging) =
                        crate::production::texture_return_staging(&route, &references)
                    {
                        out["textureReturnStaging"] = staging;
                    }
                    out["stages"]=json!(crate::production::STEPS.iter().enumerate().map(|(i,(key,label,owner))|
                        json!({"key":key,"label":label,"owner":owner,"done":i<route.completed,"implemented":i<crate::production::IMPLEMENTED}))
                        .collect::<Vec<_>>());
                    out["fileVersions"] = as_json(&route.items)?;
                    out["reviewSlots"] = live_review(crate::viewer_inspect::review(
                        &self.root,
                        &ch.path(&self.root),
                    )?);
                    out["textureGroups"] = json!(route.group_run().map(|r|r.groups.iter().enumerate()
                        .map(|(i,g)|json!({"index":i,"id":g.id,"name":g.name,"source":g.source,"components":g.components,
                            "slots":[crate::production::Slot::Texture(i as u8,crate::production::Face::Front).key(),
                                     crate::production::Slot::Texture(i as u8,crate::production::Face::Back).key()]})).collect::<Vec<_>>()).unwrap_or_default());
                }
                return Ok(out);
            }
            "asset_list" | "asset_get" => {
                let cats = assets_catalog::Catalog::open(&self.root)?;
                let record = |a: &assets_catalog::Asset| -> R<J> {
                    Ok(
                        json!({"asset":a,"review":live_review(crate::workspace::Review::open(&a.path(&self.root))?)}),
                    )
                };
                if name == "asset_get" {
                    return record(
                        cats.get(required(args, "id")?)
                            .ok_or("Asset not found in this project.")?,
                    );
                }
                let (q, o, l) = page(args)?;
                let cards = cats
                    .entries
                    .iter()
                    .filter(|a| a.name.to_lowercase().contains(&q))
                    .skip(o)
                    .take(l)
                    .map(record)
                    .collect::<R<Vec<_>>>()?;
                return Ok(json!(cards));
            }
            "gallery_import" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let id = required(args, "conceptId")?;
                let expected =
                    int_arg(args, "expectedRevision")?.ok_or("expectedRevision is required.")?;
                let files: Vec<String> =
                    serde_json::from_value(args.get("files").cloned().ok_or("files is required.")?)
                        .map_err(|_| "Provide an array of staged file names.")?;
                if files.is_empty() || files.len() > 64 {
                    return Err("Select between 1 and 64 staged images.".into());
                }
                let gallery = crate::gallery::Gallery::open(&self.root)?;
                let before = gallery
                    .get(id)
                    .ok_or("Reference concept was not found in this project.")?
                    .images
                    .len();
                let (saved, id) = gallery.import_staged(&self.root, id, expected, &files)?;
                let concept = saved.get(&id).ok_or("Saved Gallery concept is missing.")?;
                return Ok(
                    json!({"concept":concept,"added":concept.images.len()-before,
                    "duplicates":files.len()-(concept.images.len()-before)}),
                );
            }
            "reference_import" => {
                let request:crate::gallery::RegisteredRequest=serde_json::from_value(J::Object(args.clone()))
                    .map_err(|_|"Supply one exact staged file and idempotency key.")?;
                if request.project_id!=self.id {return Err("The requested project does not match this session.".into());}
                let (concept,replayed)=crate::gallery::Gallery::open_owned(&self.root)?
                    .import_registered(&self.root,request)
                    .map_err(|e|e.replace(self.root.to_string_lossy().as_ref(),"<project>"))?;
                return Ok(json!({"concept":concept,"replayed":replayed,"created":!replayed}));
            }
            "reference_list" | "reference_update" => {
                let gallery = crate::gallery::Gallery::open(&self.root)?;
                if name == "reference_list" {
                    let (q, o, l) = page(args)?;
                    let refs = gallery
                        .concepts
                        .iter()
                        .filter(|c| {
                            c.name.to_lowercase().contains(&q)
                                || c.description.to_lowercase().contains(&q)
                        })
                        .skip(o)
                        .take(l)
                        .collect::<Vec<_>>();
                    return as_json(refs);
                }
                let id = required(args, "id")?;
                let concept = gallery
                    .get(id)
                    .ok_or("Gallery concept not found in this project.")?;
                if int_arg(args, "expectedRevision")? != Some(concept.revision) {
                    return Err(
                        "Gallery concept changed. Read the current revision and retry.".into(),
                    );
                }
                let data = payload(args, &["description"])?;
                let saved = gallery.update(
                    &self.root,
                    id,
                    str_arg(args, "name")?,
                    str_arg(&data, "description")?,
                )?;
                return as_json(saved.get(id).ok_or("Saved Gallery concept is missing.")?);
            }
            "unity_report_create" | "unity_report_attach" => return self.unity_draft(name, args),
            "unity_report_publish" | "unity_report_replace_evidence" => {
                return self.unity_write(name, args);
            }
            "unity_report_list" => {
                let (q, o, l) = page(args)?;
                let book = crate::unity_report::Book::open(&self.root)?;
                return as_json(
                    book.reports
                        .iter()
                        .filter(|r| r.matches_query(&q))
                        .skip(o)
                        .take(l)
                        .cloned()
                        .map(|report| self.unity_mcp_report(report))
                        .collect::<Vec<_>>(),
                );
            }
            _ => {}
        }
        let board = plan::Board::load(&self.root)?;
        match name {
            "project_get_context" => {
                let (q, o, l) = page(args)?;
                let characters = characters::Catalog::open(&self.root)?;
                let visible = characters
                    .active_entries()
                    .filter(|c| c.name.to_lowercase().contains(&q))
                    .skip(o)
                    .take(l)
                    .collect::<Vec<_>>();
                Ok(
                    json!({"project":info,"workspace":self.root,"tasks":self.task_list(&board,args)?,"characters":visible,
                    "pagination":{"limit":l,"offset":o},"native":true}),
                )
            }
            "project_get_status" => {
                page(args)?;
                let characters = characters::Catalog::open(&self.root)?;
                let assets = assets_catalog::Catalog::open(&self.root)?;
                let reports = crate::unity_report::Book::open(&self.root)?;
                let standalone = crate::workspace::Review::open(&self.root)?;
                let pending = usize::from(standalone.candidate.is_some())
                    + characters::summaries(&characters, &self.root)
                        .values()
                        .filter(|v| v.candidate.is_some())
                        .count()
                    + assets
                        .summaries(&self.root)
                        .values()
                        .filter(|v| v.candidate.is_some())
                        .count();
                Ok(
                    json!({"counts":{"plan":board.plans.len(),"task":board.tasks.len(),"character":characters.active_entries().count(),
                    "asset":assets.entries.len(),"unityReport":reports.reports.len()},"pendingReviews":pending,"native":true}),
                )
            }
            "plan_list" => {
                let (q, o, l) = page(args)?;
                Ok(json!(
                    board
                        .plans
                        .iter()
                        .filter(|p| p.name.to_lowercase().contains(&q)
                            || p.description.to_lowercase().contains(&q))
                        .skip(o)
                        .take(l)
                        .map(|p| self.plan(&board, p))
                        .collect::<Vec<_>>()
                ))
            }
            "task_list" => as_json(self.task_list(&board, args)?),
            "plan_get_context" => self.context(&board, args),
            "task_link_character" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                Self::revision(&board, args)?;
                let id = self.task_id(&board, required(args, "id")?)?;
                let character = match args.get("characterId") {
                    Some(J::Null) => None,
                    Some(J::String(id)) => Some(id.as_str()),
                    _ => return Err("Provide an exact character ID or null.".into()),
                };
                let (next, ()) = board.update(&self.root, |draft| {
                    draft.set_character_link(&self.root, id, character)
                })?;
                Ok(self.task(&next, next.task(id).ok_or("Task no longer exists.")?))
            }
            "task_link_concept" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                Self::revision(&board, args)?;
                let id = self.task_id(&board, required(args, "id")?)?;
                let concept = match args.get("conceptId") {
                    Some(J::Null) => None,
                    Some(J::String(id)) => Some(id.as_str()),
                    _ => return Err("Provide an exact Gallery concept ID or null.".into()),
                };
                let next = board.update_concept_link(&self.root, board.revision(), id, concept)?;
                Ok(self.task(&next, next.task(id).ok_or("Task no longer exists.")?))
            }
            "task_pin_source" => {
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                Self::revision(&board, args)?;
                let id = self.task_id(&board, required(args, "id")?)?;
                let concept = required(args, "conceptId")?;
                let concept_version = int_arg(args, "conceptRevision")?;
                let selection = match (args.get("imageSha256"), concept_version) {
                    (Some(J::Null), None) => None,
                    (Some(J::String(digest)), Some(version)) if version > 0 => Some((digest.as_str(), version)),
                    _ => return Err("Select an exact SHA-256 with conceptRevision, or null without conceptRevision.".into()),
                };
                let next =
                    board.update_source(&self.root, board.revision(), id, concept, selection)?;
                Ok(self.task(&next, next.task(id).ok_or("Task no longer exists.")?))
            }
            "plan_create" | "plan_update" => self.edit_plan(&board, name, args),
            "task_create" | "task_update" | "task_update_progress" | "task_link" => {
                self.edit_task(&board, name, args)
            }
            _ => Err("Tool unavailable in this native project endpoint.".into()),
        }
    }

    fn resume_plan(&self, args: &Map<String, J>) -> R<J> {
        let intent = required(args, "intent")?;
        if required(args, "kind")? != "plan" {
            return Err("Choose an exact plan and one of its member tasks.".into());
        }
        if intent == "character"
            && ["assetMode", "target"]
                .iter()
                .any(|key| args.contains_key(*key))
        {
            return Err("Character operations do not accept Asset Studio creation inputs.".into());
        }
        match (intent, required(args, "mode")?) {
            ("character", "resume")
                if !args.contains_key("assetJobId") && !args.contains_key("name") =>
            {
                self.prepare_character(args, true)
            }
            ("character", "resume") => {
                Err("Character resume does not accept an assetJobId or name.".into())
            }
            ("character", "create") => self.create_plan_character(args),
            ("asset", "create") => self.create_plan_asset(args),
            ("asset", "resume") => {
                if [
                    "characterId",
                    "conceptId",
                    "conceptRevision",
                    "imageSha256",
                    "name",
                    "assetMode",
                    "target",
                ]
                .iter()
                .any(|key| args.contains_key(*key))
                {
                    return Err(
                        "Asset Studio resume does not accept Character or Gallery inputs.".into(),
                    );
                }
                if required(args, "projectId")? != self.id {
                    return Err("The requested project does not match this session.".into());
                }
                let (real, info) = projects::inspect_project(&self.root)?;
                if real != self.root || info.id != self.id {
                    return Err("The MCP project has changed. Reconnect.".into());
                }
                let plan = required(args, "id")?;
                let task = required(args, "taskId")?;
                let job = required(args, "assetJobId")?;
                let board = plan::Board::load(&self.root)?;
                Self::revision(&board, args)?;
                let plan_id = self.plan_id(&board, plan)?;
                let scope = crate::asset_studio_jobs::planner_link::Scope {
                    root: self.root.clone(),
                    project: self.id.clone(),
                    task: self.task_id(&board, task)?,
                };
                let opened = crate::asset_studio_jobs::planner_link::open_in_plan(
                    &scope, job, &board, plan_id,
                )?;
                let context = crate::asset_studio_jobs::get(&self.root, &self.id, job)?;
                opened.recheck(&scope)?;
                Ok(json!({
                    "projectId":self.id,"planId":plan,"taskId":task,"assetJobId":job,
                    "boardRevision":board.revision(),"context":context,"startsGeneration":false
                }))
            }
            _ => Err("Choose an explicit supported intent and mode.".into()),
        }
    }

    fn create_plan_character(&self, args: &Map<String, J>) -> R<J> {
        if args.contains_key("characterId") || args.contains_key("assetJobId") {
            return Err("Character creation does not accept an existing card or job ID.".into());
        }
        if required(args, "projectId")? != self.id {
            return Err("The requested project does not match this session.".into());
        }
        let board = plan::Board::load_owned(&self.root)?;
        Self::revision(&board, args)?;
        let plan = required(args, "id")?;
        let task = required(args, "taskId")?;
        let plan_id = self.plan_id(&board, plan)?;
        let task_id = self.task_id(&board, task)?;
        let name = required(args, "name")?;
        let digest = required(args, "imageSha256")?;
        let concept_revision = int_arg(args, "conceptRevision")?
            .filter(|rev| *rev > 0)
            .ok_or("conceptRevision must be a positive integer.")?;
        if !crate::characters::valid_digest(digest) {
            return Err("Provide the exact pinned source SHA-256.".into());
        }
        let result = plan::Board::create_character_in_plan(
            &self.root,
            &self.id,
            &plan::CharacterCreation {
                task_id,
                board_revision: board.revision(),
                concept_id: required(args, "conceptId")?.to_owned(),
                concept_revision,
                image_sha256: digest.to_owned(),
                name: name.to_owned(),
            },
            plan_id,
        )?;
        Ok(json!({
            "projectId":self.id, "planId":plan, "taskId":task,
            "characterId":result.card_id, "created":result.created,
            "boardRevision":result.board.revision(),"startsGeneration":false
        }))
    }

    fn create_plan_asset(&self, args: &Map<String, J>) -> R<J> {
        use crate::asset_studio_jobs::{self as jobs, planner_link};
        if args.contains_key("characterId") || args.contains_key("assetJobId") {
            return Err("Asset Studio creation does not accept an existing card or job ID.".into());
        }
        if required(args, "projectId")? != self.id {
            return Err("The requested project does not match this session.".into());
        }
        let board = plan::Board::load_owned(&self.root)?;
        Self::revision(&board, args)?;
        let plan = required(args, "id")?;
        let task = required(args, "taskId")?;
        let plan_id = self.plan_id(&board, plan)?;
        let scope = planner_link::Scope {
            root: self.root.clone(),
            project: self.id.clone(),
            task: self.task_id(&board, task)?,
        };
        let name = required(args, "name")?;
        let target = required(args, "target")?;
        let mode = match required(args, "assetMode")? {
            "composite" => jobs::Mode::Composite,
            "prop-set" => jobs::Mode::PropSet,
            _ => return Err("Choose composite or prop-set.".into()),
        };
        let concept = required(args, "conceptId")?;
        let revision = int_arg(args, "conceptRevision")?
            .filter(|rev| *rev > 0)
            .ok_or("conceptRevision must be a positive integer.")?;
        let digest = required(args, "imageSha256")?;
        if !crate::characters::valid_digest(digest) {
            return Err("Provide the exact pinned source SHA-256.".into());
        }
        let prepared = planner_link::prepare_in_plan(scope, &board, plan_id)?;
        if prepared.reference.concept_id != concept
            || prepared.reference.concept_revision != revision
            || prepared.reference.image.sha256 != digest
        {
            return Err("Choose the exact Gallery source pinned to this task.".into());
        }
        let job = planner_link::confirm(&prepared, mode, name, target, || Ok(()))?;
        let opened = planner_link::open_in_plan(prepared.scope(), &job, &board, plan_id)?;
        let context = jobs::get(&self.root, &self.id, &job)?;
        opened.recheck(prepared.scope())?;
        Ok(json!({
            "projectId":self.id,"planId":plan,"taskId":task,"assetJobId":job,
            "boardRevision":board.revision(),"stage":context["job"]["stage"],
            "imageGenerationMode":context["job"]["imageGenerationMode"],"startsGeneration":false
        }))
    }

    fn prepare_character(&self, args: &Map<String, J>, from_plan: bool) -> R<J> {
        if required(args, "projectId")? != self.id {
            return Err("The requested project does not match this session.".into());
        }
        let (real, info) = projects::inspect_project(&self.root)?;
        if real != self.root || info.id != self.id {
            return Err("The MCP project has changed. Reconnect.".into());
        }
        let board = plan::Board::load(&self.root)?;
        Self::revision(&board, args)?;
        let plan = if from_plan {
            Some(required(args, "id")?)
        } else {
            None
        };
        let plan_id = plan.map(|id| self.plan_id(&board, id)).transpose()?;
        let task = required(args, if from_plan { "taskId" } else { "id" })?;
        let task_id = self.task_id(&board, task)?;
        let character = required(args, "characterId")?;
        let concept = required(args, "conceptId")?;
        let source = required(args, "imageSha256")?;
        if source.len() != 64
            || !source
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err("Provide the exact pinned source SHA-256.".into());
        }
        let concept_revision = int_arg(args, "conceptRevision")?
            .filter(|rev| *rev > 0)
            .ok_or("conceptRevision must be a positive integer.")?;
        let prepared = plan::Board::prepare_character_in_plan(
            &self.root,
            &self.id,
            plan::CharacterPreparation {
                task_id,
                board_revision: board.revision(),
                card_id: character,
                concept_id: concept,
                concept_revision,
                source_digest: source,
            },
            false,
            plan_id,
        )?;
        let stage = crate::production::STEPS
            .get(prepared.completed)
            .map(|(key, label, _)| json!({"key":key, "label":label}));
        let mut reply = json!({
            "projectId":self.id,"taskId":task,"characterId":character,
            "conceptId":concept,"imageSha256":source,"referenceAdded":prepared.added,
            "boardRevision":board.revision(),"routeRevision":prepared.route_revision,
            "completed":prepared.completed,"stage":stage
        });
        if let Some(plan) = plan {
            reply["planId"] = json!(plan);
        }
        Ok(reply)
    }

    // Native reports store local Planner keys, while all MCP Planner routes
    // require project-scoped IDs. Convert only on the way out; keep native
    // storage and the UI's report links unchanged.
    fn unity_mcp_report(&self, mut report: crate::unity_report::Report) -> crate::unity_report::Report {
        report.task_ids = report.task_ids.iter().filter_map(|stored| {
            let native = stored.parse::<plan::Id>().ok()?;
            (native.to_string() == *stored).then(|| self.id("task", native))
        }).collect();
        report
    }

    fn unity_mcp_receipt(&self, mut receipt: crate::unity_report::Receipt) -> R<J> {
        receipt.report = self.unity_mcp_report(receipt.report);
        as_json(receipt)
    }

    fn unity_draft(&self, name: &str, args: &Map<String, J>) -> R<J> {
        use crate::unity_report as report;
        if str_arg(args, "projectId")?.is_some_and(|id| id != self.id) {
            return Err("The requested project does not match this session.".into());
        }
        if name == "unity_report_create" {
            let mut input: report::DraftRequest =
                serde_json::from_value(J::Object(args.clone())).map_err(|e| e.to_string())?;
            let board = plan::Board::load(&self.root)?;
            input.task_ids = input
                .task_ids
                .iter()
                .map(|id| self.task_id(&board, id).map(|id| id.to_string()))
                .collect::<R<Vec<_>>>()?;
            let allowed = board
                .tasks
                .iter()
                .map(|task| task.id.to_string())
                .collect::<Vec<_>>();
            self.unity_mcp_receipt(report::create_mcp_draft(&self.root, input, &allowed)?)
        } else {
            let input: report::DraftAttachment =
                serde_json::from_value(J::Object(args.clone())).map_err(|e| e.to_string())?;
            self.unity_mcp_receipt(report::attach_mcp_draft(&self.root, input)?)
        }
    }

    fn unity_write(&self, name: &str, args: &Map<String, J>) -> R<J> {
        if name == "unity_report_publish" {
            let mut input: crate::unity_report::Publish =
                serde_json::from_value(J::Object(args.clone())).map_err(|e| e.to_string())?;
            if input.project_id.as_ref().is_some_and(|id| id != &self.id) {
                return Err("The requested project does not match this session.".into());
            }
            let unity_path = &input.unity_project_path;
            let known = crate::unity_report::Book::open(&self.root)?
                .reports
                .iter()
                .any(|report| report.unity_project_path.as_ref() == Some(unity_path));
            let local = unity_path
                .strip_prefix(&self.root)
                .ok()
                .filter(|p| {
                    p.components()
                        .all(|c| matches!(c, std::path::Component::Normal(_)))
                })
                .is_some()
                && unity_path
                    .canonicalize()
                    .is_ok_and(|p| p.starts_with(&self.root));
            if !known && !local {
                return Err(
                    "Select this Unity project once in the app before using it over MCP.".into(),
                );
            }
            input.project_id = Some(self.id.clone());
            let board = plan::Board::load(&self.root)?;
            input.task_ids = input
                .task_ids
                .iter()
                .map(|id| self.task_id(&board, id).map(|id| id.to_string()))
                .collect::<R<Vec<_>>>()?;
            let allowed = board
                .tasks
                .iter()
                .map(|p| p.id.to_string())
                .collect::<Vec<_>>();
            for path in input.evidence.values_mut() {
                *path = self.evidence(path)?;
            }
            if let Some(views) = &mut input.video_views {
                for view in views {
                    for path in view.evidence.values_mut() {
                        *path = self.evidence(path)?;
                    }
                }
            }
            self.unity_mcp_receipt(crate::unity_report::publish(&self.root, input, &allowed)?)
        } else {
            let mut input: crate::unity_report::Replacement =
                serde_json::from_value(J::Object(args.clone())).map_err(|e| e.to_string())?;
            input.path = self.evidence(&input.path)?;
            self.unity_mcp_receipt(crate::unity_report::replace(&self.root, input)?)
        }
    }

    fn evidence(&self, value: &Path) -> R<PathBuf> {
        let inbox = self.root.join("unity-evidence-inbox");
        let parent = inbox.symlink_metadata().map_err(
            |_| "Create unity-evidence-inbox inside the project, then place evidence files there.",
        )?;
        if !parent.is_dir()
            || parent.file_type().is_symlink()
            || inbox.canonicalize().ok().as_deref() != Some(&inbox)
        {
            return Err("Evidence inbox may not point outside this project.".into());
        }
        let path = if value.is_absolute() {
            value.to_owned()
        } else {
            inbox.join(value)
        };
        let canonical = path
            .canonicalize()
            .map_err(|_| "Evidence file does not exist in this project's inbox.")?;
        let file = path.symlink_metadata().map_err(|e| e.to_string())?;
        if !file.is_file() || file.file_type().is_symlink() || canonical.parent() != Some(&inbox) {
            return Err(
                "Evidence must be a regular file directly inside this project's inbox.".into(),
            );
        }
        Ok(canonical)
    }

    fn context(&self, b: &plan::Board, args: &Map<String, J>) -> R<J> {
        let kind = str_arg(args, "kind")?.unwrap_or("plan");
        let which = str_arg(args, "id")?;
        let name = str_arg(args, "name")?;
        if which.is_none() && name.is_none() {
            return Err("Provide an exact name or ID.".into());
        }
        let matches = |id: String, n: &str| {
            which.map_or_else(
                || name.is_some_and(|s| n.trim().to_lowercase() == s.trim().to_lowercase()),
                |s| s == id,
            )
        };
        match kind {
            "plan" => {
                let hits = b
                    .plans
                    .iter()
                    .filter(|p| matches(self.id("plan", p.id), &p.name))
                    .collect::<Vec<_>>();
                if hits.len() != 1 {
                    return Ok(
                        json!({"found":false,"ambiguous":hits.len()>1,"candidates":hits.iter().map(|p|self.plan(b,p)).collect::<Vec<_>>()}),
                    );
                }
                let p = hits[0];
                Ok(
                    json!({"found":true,"target":self.plan(b,p),"tasks":b.tasks.iter().filter(|t|t.plan_id==Some(p.id)).map(|t|self.task(b,t)).collect::<Vec<_>>()}),
                )
            }
            "task" => {
                let hits = b
                    .tasks
                    .iter()
                    .filter(|t| matches(self.id("task", t.id), &t.name))
                    .collect::<Vec<_>>();
                if hits.len() != 1 {
                    return Ok(
                        json!({"found":false,"ambiguous":hits.len()>1,"candidates":hits.iter().map(|t|self.task(b,t)).collect::<Vec<_>>()}),
                    );
                }
                let t = hits[0];
                let concept_link = t.concept_id.as_deref().map(|id| {
                    match crate::gallery::Gallery::open(&self.root) {
                        Ok(gallery) => match gallery.get(id) {
                            Some(c) => {
                                json!({"state":if c.archived { "archived" } else { "active" },
                                "id":id,"name":c.name,"revision":c.revision})
                            }
                            None => json!({"state":"missing","id":id}),
                        },
                        Err(_) => json!({"state":"unavailable","id":id}),
                    }
                });
                let source = match t.source.as_ref() {
                    Some(pin) => match t.verify_source(&self.root) {
                        Ok(r) => json!({"state":"verified","conceptId":r.concept_id,
                            "name":r.image.name,"imageSha256":r.image.sha256,
                            "conceptRevision":r.concept_revision}),
                        Err(reason) => {
                            json!({"state":"blocked","imageSha256":pin.image_sha256,"reason":reason})
                        }
                    },
                    None => json!({"state":"unselected"}),
                };
                Ok(
                    json!({"found":true,"target":self.task(b,t),"conceptLink":concept_link,"productionSource":source,
                        "productionBlocker":b.check_character_handoff(t).err(),"blockers":b.blockers(t).iter().map(|t|self.task(b,t)).collect::<Vec<_>>()}),
                )
            }
            _ => Err("kind must be plan or task.".into()),
        }
    }
    fn revision(board: &plan::Board, args: &Map<String, J>) -> R<()> {
        if int_arg(args, "expectedRevision")? == Some(board.revision()) {
            Ok(())
        } else {
            Err("Plan changed. Read the current revision and retry.".into())
        }
    }
    fn edit_plan(&self, b: &plan::Board, name: &str, args: &Map<String, J>) -> R<J> {
        let add = name == "plan_create";
        let data = payload(
            args,
            if add {
                &["description"]
            } else {
                &["description", "milestones", "appendMilestone"]
            },
        )?;
        if let Some(append) = data.get("appendMilestone") {
            if args.contains_key("name") || data.len() != 1 {
                return Err("Append a milestone separately from other plan updates.".into());
            }
            Self::revision(b, args)?;
            let id = self.plan_id(b, required(args, "id")?)?;
            let row = append.as_object().filter(|row| row.len() == 1)
                .ok_or("An appended milestone must contain only its name.")?;
            let title = required(row, "name")?.trim();
            let (next, ()) = b.update(&self.root, |dst| {
                let (root, info) = projects::inspect_project(&self.root)
                    .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
                if root != self.root || info.id != self.id {
                    return Err("The MCP project has changed. Reconnect.".into());
                }
                let milestone = dst.new_id()?;
                dst.plan_mut(id)?.milestones.push(plan::Milestone {
                    id: milestone, name: title.into(), ..Default::default()
                });
                Ok(())
            })?;
            return Ok(self.plan(&next, next.plan(id).ok_or("Plan could not be read after save.")?));
        }
        if let Some(updates) = data.get("milestones") {
            if args.contains_key("name") || data.contains_key("description") {
                return Err(
                    "Update milestone fields separately from the plan name or description."
                        .into(),
                );
            }
            return self.update_plan_milestone(b, args, updates);
        }
        let key = if add {
            creation_key(args, "plan")?
        } else {
            None
        };
        let id = if add {
            None
        } else {
            Self::revision(b, args)?;
            Some(self.plan_id(b, required(args, "id")?)?)
        };
        let name = if add {
            Some(required(args, "name")?)
        } else {
            str_arg(args, "name")?
        };
        let description = str_arg(&data, "description")?;
        let (next, id) = b.update(&self.root, |dst| {
            if let Some(key) = &key
                && let Some(id) = dst.mcp_creates.get(key)
            {
                return Ok(*id);
            }
            let id = if let Some(id) = id {
                id
            } else {
                let id = dst.new_id()?;
                dst.plans.push(plan::Plan {
                    id,
                    ..Default::default()
                });
                id
            };
            let p = dst.plan_mut(id)?;
            if let Some(n) = name {
                p.name = n.trim().into();
            }
            if let Some(n) = description {
                p.description = n.into();
            }
            if let Some(key) = key {
                dst.mcp_creates.insert(key, id);
            }
            Ok(id)
        })?;
        Ok(self.plan(
            &next,
            next.plan(id).ok_or("Plan could not be read after save.")?,
        ))
    }
    fn update_plan_milestone(&self, b: &plan::Board, args: &Map<String, J>, updates: &J) -> R<J> {
        Self::revision(b, args)?;
        let id = self.plan_id(b, required(args, "id")?)?;
        let Some([row]) = updates.as_array().map(Vec::as_slice) else {
            return Err("Supply exactly one existing milestone in data.milestones.".into());
        };
        let row = row
            .as_object()
            .filter(|r| r.len() >= 2 && r.contains_key("id") && r.keys().all(|key|
                matches!(key.as_str(), "id" | "name" | "dueDate" | "priority" | "dependencies" | "progress")))
            .ok_or("Supply the milestone ID and at least one supported milestone field.")?;
        let plan = b.plan(id).ok_or("Plan not found.")?;
        let resolve = |wire: &str| plan.milestones.iter()
            .find(|m| self.id("milestone", m.id) == wire)
            .map(|m| m.id).ok_or("Milestone not found under this plan.");
        let milestone = resolve(required(row, "id")?)?;
        let name = str_arg(row, "name")?.map(str::trim);
        let due = str_arg(row, "dueDate")?;
        if let Some(due) = due { plan::date(due)?; }
        let priority = str_arg(row, "priority")?.map(parse_priority).transpose()?;
        let progress = int_arg(row, "progress").map_err(|_| "Milestone progress must be an integer from 0 to 100.")?;
        if progress.is_some_and(|v| v > 100) {
            return Err("Milestone progress must be an integer from 0 to 100.".into());
        }
        let deps = row.get("dependencies").map(|value| -> R<Vec<plan::Id>> {
            let entries = value.as_array().filter(|items| items.len() <= 100)
                .ok_or("Supply at most 100 same-plan milestone dependency IDs.")?;
            let mut seen = std::collections::HashSet::new();
            entries.iter().map(|value| {
                let dep = resolve(value.as_str().ok_or("Expected an exact milestone dependency ID.")?)?;
                if dep == milestone || !seen.insert(dep) {
                    return Err("A milestone cannot depend on itself or repeat a dependency.".into());
                }
                Ok(dep)
            }).collect()
        }).transpose()?;
        // Same completion gates and atomic save as the Planner inspector.
        let (next, ()) = b.update(&self.root, |dst| {
            let (real, info) = projects::inspect_project(&self.root)
                .map_err(|_| "Cannot read the MCP project. Reconnect.")?;
            if real != self.root || info.id != self.id {
                return Err("The MCP project has changed. Reconnect.".into());
            }
            let item = dst.milestone_mut(id, milestone)?;
            if let Some(name) = name { item.name = name.into(); }
            if let Some(due) = due { item.due = due.into(); }
            if let Some(priority) = priority { item.priority = priority; }
            if let Some(progress) = progress { item.progress = progress as u8; }
            if let Some(deps) = deps { item.dependencies = deps; }
            Ok(())
        })?;
        Ok(self.plan(
            &next,
            next.plan(id).ok_or("Plan could not be read after save.")?,
        ))
    }
    fn edit_task(&self, b: &plan::Board, op: &str, args: &Map<String, J>) -> R<J> {
        let add = op == "task_create";
        let key = if add {
            creation_key(args, "task")?
        } else {
            None
        };
        let id = if add {
            None
        } else {
            Self::revision(b, args)?;
            Some(self.task_id(b, required(args, "id")?)?)
        };
        let data = payload(
            args,
            &[
                "description",
                "dueDate",
                "due",
                "priority",
                "status",
                "progress",
                "archived",
                "planId",
                "parentId",
                "milestoneId",
                "dependencies",
                "checklist",
            ],
        )?;
        let title = if add {
            Some(required(args, "name")?)
        } else {
            str_arg(args, "name")?
        };
        let described = str_arg(&data, "description")?;
        let due = str_arg(&data, "dueDate")?.or(str_arg(&data, "due")?);
        let priority = str_arg(&data, "priority")?
            .map(parse_priority)
            .transpose()?;
        let status = str_arg(args, "status")?
            .or(str_arg(&data, "status")?)
            .map(parse_status)
            .transpose()?;
        let progress = int_arg(args, "progress")?.or(int_arg(&data, "progress")?);
        if progress.is_some_and(|x| x > 100) {
            return Err("Progress must be 0–100.".into());
        }
        let archived = data
            .get("archived")
            .map(|v| v.as_bool().ok_or("archived must be a boolean."))
            .transpose()?;
        let mut plan_id = data
            .get("planId")
            .map(|v| {
                if v.is_null() {
                    Ok(None)
                } else {
                    self.plan_id(b, v.as_str().ok_or("Invalid planId.")?)
                        .map(Some)
                }
            })
            .transpose()?;
        let mut parent_id = data
            .get("parentId")
            .map(|v| {
                if v.is_null() {
                    Ok(None)
                } else {
                    self.task_id(b, v.as_str().ok_or("Invalid parentId.")?)
                        .map(Some)
                }
            })
            .transpose()?;
        let diff_dep = data
            .get("dependencies")
            .map(|v| {
                v.as_array()
                    .ok_or("dependencies must be an array.")?
                    .iter()
                    .map(|v| self.task_id(b, v.as_str().ok_or("Invalid dependency ID.")?))
                    .collect::<R<Vec<_>>>()
            })
            .transpose()?;
        let mut extra_dep = None;
        if let Some(parent) = str_arg(args, "parentId")? {
            let role = str_arg(args, "role")?.unwrap_or("task");
            match role {
                "task" => plan_id = Some(Some(self.plan_id(b, parent)?)),
                "subtask" | "parent" => parent_id = Some(Some(self.task_id(b, parent)?)),
                "dependency" | "depends_on" => extra_dep = Some(self.task_id(b, parent)?),
                _ => return Err("Unsupported native link role.".into()),
            }
        }
        let (next, id) = b.update(&self.root, |dst| {
            if let Some(key) = &key
                && let Some(id) = dst.mcp_creates.get(key)
            {
                return Ok(*id);
            }
            let id = if let Some(id) = id {
                id
            } else {
                let id = dst.new_id()?;
                dst.tasks.push(plan::Task {
                    id,
                    ..Default::default()
                });
                id
            };
            let trial = dst.task(id).ok_or("Task missing.")?.clone();
            let final_plan = plan_id.unwrap_or(trial.plan_id);
            let milestone = data
                .get("milestoneId")
                .map(|v| {
                    if v.is_null() {
                        return Ok(None);
                    }
                    let eid = v.as_str().ok_or("Invalid milestoneId.")?;
                    let parent = final_plan
                        .and_then(|id| dst.plan(id))
                        .ok_or("Set a plan before a milestone.")?;
                    parent
                        .milestones
                        .iter()
                        .map(|m| m.id)
                        .find(|id| self.id("milestone", *id) == eid)
                        .map(Some)
                        .ok_or("Milestone not found under the task's plan.".to_string())
                })
                .transpose()?;
            let checklist = if let Some(v) = data.get("checklist") {
                let mut next = Vec::new();
                for s in v.as_array().ok_or("checklist must be an array.")? {
                    let s = s.as_object().ok_or("Invalid checklist step.")?;
                    let sid = if let Some(external) = str_arg(s, "id")? {
                        trial
                            .checklist
                            .iter()
                            .map(|s| s.id)
                            .find(|id| self.id("step", *id) == external)
                            .ok_or("Step not found under this task.")?
                    } else {
                        dst.new_id()?
                    };
                    let done = s
                        .get("completed")
                        .map(|v| v.as_bool().ok_or("completed must be a boolean."))
                        .transpose()?
                        .unwrap_or(false);
                    next.push(plan::Step {
                        id: sid,
                        name: required(s, "name")?.trim().to_owned(),
                        done,
                    });
                }
                Some(next)
            } else {
                None
            };
            let t = dst.task_mut(id)?;
            if let Some(value) = title {
                t.name = value.trim().into();
            }
            if let Some(value) = described {
                t.description = value.into();
            }
            if let Some(value) = due {
                t.due = value.into();
            }
            if let Some(value) = priority {
                t.priority = value;
            }
            if let Some(value) = status {
                t.status = value;
            }
            if let Some(value) = progress {
                t.progress = value as u8;
            }
            if let Some(value) = archived {
                t.archived = value;
            }
            if let Some(value) = plan_id {
                if t.plan_id != value {
                    t.milestone_id = None;
                }
                t.plan_id = value;
            }
            if let Some(value) = parent_id {
                t.parent_id = value;
            }
            if let Some(value) = milestone {
                t.milestone_id = value;
            }
            if let Some(value) = diff_dep {
                t.dependencies = value;
            }
            if let Some(value) = extra_dep
                && !t.dependencies.contains(&value)
            {
                t.dependencies.push(value);
            }
            if let Some(value) = checklist {
                if status.is_none()
                    && t.status == plan::Status::Done
                    && value.iter().any(|s| !s.done)
                {
                    t.status = plan::Status::Todo;
                }
                t.checklist = value;
            }
            if let Some(key) = key {
                dst.mcp_creates.insert(key, id);
            }
            Ok(id)
        })?;
        Ok(self.task(
            &next,
            next.task(id).ok_or("Task could not be read after save.")?,
        ))
    }
}

pub fn command_config(root: &Path) -> R<String> {
    let (root, _) = projects::inspect_project(root)?;
    let executable = std::env::current_exe().map_err(|e| e.to_string())?;
    let command = executable.to_str().ok_or("MCP requires Unicode paths.")?;
    let path = root.to_str().ok_or("MCP requires Unicode paths.")?;
    Ok(format!(
        "[mcp_servers.aetherflow_project]\ncommand = {}\nargs = {}\nstartup_timeout_sec = 20\ntool_timeout_sec = 120",
        json!(command),
        json!(["--project-mcp", path])
    ))
}
pub fn serve(root: &Path) -> R<()> {
    let (root, info) = projects::inspect_project(root)?;
    run_with_ui(
        Scope { root, id: info.id },
        std::io::stdin().lock(),
        BufWriter::new(std::io::stdout().lock()),
        crate::ui_context_live::capability_from_subprocess_env(),
    )
}

fn response(id: &J, result: J) -> J {
    json!({"jsonrpc":"2.0","id":id,"result":result})
}
fn error(id: &J, code: i32, message: &str) -> J {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

fn viewer_capture_reply(scope: &Scope, id: &J, args: &Map<String, J>) -> R<J> {
    use base64::Engine as _;
    if required(args, "projectId")? != scope.id {
        return Err("The requested project does not match this session.".into());
    }
    let character = required(args, "characterId")?;
    if !characters::valid_id(character) {
        return Err("Provide an exact Character card ID.".into());
    }
    let exact = match required(args, "mode")? {
        "latest" if args.contains_key("captureId") || args.contains_key("expectedPngSha256") => {
            return Err("Latest metadata does not take a capture ID or PNG SHA-256.".into());
        }
        "latest" => None,
        "read" => Some((
            required(args, "captureId")?,
            required(args, "expectedPngSha256")?,
        )),
        _ => return Err("Choose latest metadata or an exact read.".into()),
    };
    let verified = crate::viewer_capture::verify_for_mcp(
        crate::viewer_capture::Owner {
            root: scope.root.clone(),
            project: scope.id.clone(),
            card: character.into(),
        },
        exact,
    )?;
    let metadata = json!({"ok":true,"data":verified.metadata()});
    let mut content = vec![json!({"type":"text","text":metadata.to_string()})];
    if let Some(png) = verified.png() {
        // The capture reader checked the wire budget and original PNG before
        // allocating this base64. Do not re-encode the image or embed it in text.
        content.push(json!({
            "type":"image",
            "mimeType":"image/png",
            "data":base64::engine::general_purpose::STANDARD.encode(png),
        }));
    }
    let reply = response(id, json!({"isError":false,"content":content}));
    // Keep custody alive across PNG wrapping, right before the stdio reply.
    verified.recheck()?;
    Ok(reply)
}

fn extended_partition_request(request: &J) -> bool {
    request["jsonrpc"] == "2.0"
        && (request["id"].is_number() || request["id"].is_string())
        && request["method"] == "tools/call"
        && matches!(
            (request["params"]["name"].as_str(), request["params"]["arguments"]["mode"].as_str()),
            (Some("asset_job_surface_run"), Some("partition"))
            | (Some("guided_surface_run"), Some("prepare-groups"))
        )
        && request["params"]["arguments"]["assignments"].is_array()
}

#[cfg(test)]
fn run(scope: Scope, reader: impl BufRead, writer: impl Write) -> R<()> {
    run_with_ui(scope, reader, writer, None)
}


#[cfg(test)]
pub(crate) fn register_asset_over_test_stdio(p: &projects::Project, args: J) -> R<J> {
    call_over_test_stdio(p,"asset_register",args)
}

#[cfg(test)]
pub(crate) fn call_over_test_stdio(p:&projects::Project,tool_name:&str,args:J)->R<J>{
    let scope=Scope{root:p.root.clone(),id:p.info.id.clone()};
    let frames=[
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
        json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
               "params":{"name":tool_name,"arguments":args}}),
    ];
    let input=frames.iter().map(|v|v.to_string()+"\n").collect::<String>();
    let mut output=Vec::new();
    run(scope,input.as_bytes(),&mut output)?;
    let line=std::str::from_utf8(&output).map_err(|e|e.to_string())?.lines().nth(1)
        .ok_or("Missing Asset registration response.")?;
    let response: J=serde_json::from_str(line).map_err(|e|e.to_string())?;
    let content=response["result"]["content"][0]["text"].as_str().ok_or_else(||response.to_string())?;
    let reply: J=serde_json::from_str(content).map_err(|e|e.to_string())?;
    if reply["ok"]==true { Ok(reply["data"].clone()) } else { Err(content.into()) }
}

fn run_with_ui(
    scope: Scope, mut reader: impl BufRead, mut writer: impl Write,
    ui: Option<crate::ui_context_live::Capability>,
) -> R<()> {
    let tools = catalog();
    let mut initialized = false;
    let mut ready = false;
    loop {
        let mut raw = Vec::new();
        let size = (&mut reader)
            .take(MAX_PARTITION_REQUEST + 1)
            .read_until(b'\n', &mut raw)
            .map_err(|e| e.to_string())?;
        if size == 0 {
            break;
        }
        if size as u64 > MAX_PARTITION_REQUEST {
            return Err("MCP message exceeds the 4 MiB partition envelope.".into());
        }
        let parsed = serde_json::from_slice::<J>(&raw);
        if size as u64 > MAX_REQUEST && !parsed.as_ref().is_ok_and(extended_partition_request) {
            return Err("MCP message exceeds 512 KiB.".into());
        }
        if raw.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let reply = match parsed {
            Err(_) => error(&J::Null, -32700, "Invalid JSON."),
            Ok(ref r) if r["jsonrpc"] != "2.0" || !r["method"].is_string() => {
                error(&r["id"], -32600, "Invalid request.")
            }
            Ok(ref r) if r.get("id").is_none() => {
                if r["method"] == "notifications/initialized" && initialized {
                    ready = true;
                }
                continue;
            }
            Ok(ref r) if !r["id"].is_number() && !r["id"].is_string() => {
                error(&J::Null, -32600, "Invalid request ID.")
            }
            Ok(r) => {
                let id = &r["id"];
                match r["method"].as_str().unwrap_or_default() {
                    "initialize" if !initialized => {
                        if let Some(version) = r["params"]["protocolVersion"].as_str() {
                            initialized = true;
                            response(
                                id,
                                json!({"protocolVersion":PROTOCOLS.iter().find(|p|**p==version).copied().unwrap_or(PROTOCOLS[0]),
                                "serverInfo":{"name":"aetherflow-project","version":env!("CARGO_PKG_VERSION")},
                                "capabilities":{"tools":{"listChanged":false}},
                                "instructions":"Native project API, one project per session. Only listed operations are supported; model review is a separate endpoint."}),
                            )
                        } else {
                            error(id, -32602, "protocolVersion is required.")
                        }
                    }
                    "ping" => response(id, json!({})),
                    _ if !ready => error(id, -32002, "Initialize first."),
                    "tools/list" => response(
                        id,
                        json!({"tools":tools.iter().map(|t| {
                            let mut annotations = json!({"readOnlyHint":t.read_only,
                                "destructiveHint":false,"openWorldHint":false});
                            if matches!(t.name, VIEWER_CAPTURE_READ | VIEWER_CAPTURE_REQUEST | "asset_job_return_map" | "asset_job_shared_sheets" | "asset_job_components_list" | "asset_job_photos_read" | "texture_annotation_list" | "texture_annotation_get" | "guided_asset_preview_status" | "guided_material_audit" |  "guided_handoff_inspect" | "guided_handoff_prepare" | "guided_handoff_archive_prepare" | "guided_components_list" | "guided_candidates_list" | "guided_candidate_restore" | "guided_manual_image_prompts_context" | "guided_manual_image_prompts_save" | "model_workbench_begin_correction") {
                                annotations["idempotentHint"] = true.into();
                            }
                            json!({"name":t.name,"description":t.description,"inputSchema":t.schema,
                                "annotations":annotations})
                        }).collect::<Vec<_>>()}),
                    ),
                    "tools/call" => {
                        let p = &r["params"];
                        let Some(t) = tools.iter().find(|t| p["name"] == t.name) else {
                            send(
                                &mut writer,
                                &error(id, -32602, "Unknown native project tool."),
                            )?;
                            continue;
                        };
                        let empty = Map::new();
                        let args = match p.get("arguments") {
                            None => Some(&empty),
                            Some(v) => v.as_object(),
                        };
                        let checked = args
                            .ok_or("arguments must be a JSON object.".to_string())
                            .and_then(|a| {
                                if let Some(key) =
                                    a.keys().find(|k| t.schema["properties"].get(*k).is_none())
                                {
                                    if matches!(t.name, VIEWER_CAPTURE_READ | VIEWER_CAPTURE_REQUEST) {
                                        return Err("Unknown viewport capture argument.".into());
                                    }
                                    return Err(format!("Unknown argument: {key}."));
                                }
                                if let Some(key) = t.schema["required"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(J::as_str)
                                    .find(|k| !a.contains_key(*k))
                                {
                                    return Err(format!("Missing argument: {key}."));
                                }
                                Ok(a)
                            });
                        if t.name == VIEWER_CAPTURE_READ {
                            match checked.and_then(|a| viewer_capture_reply(&scope, id, a)) {
                                Ok(reply) => reply,
                                Err(message) => {
                                    let payload = json!({"ok":false,"error":{"message":message}});
                                    response(
                                        id,
                                        json!({"isError":true,"content":[{"type":"text","text":payload.to_string()}]}),
                                    )
                                }
                            }
                        } else {
                            let (payload, failed) =
                                match checked.and_then(|a| {
                                    if !matches!(t.name, "ui_get_context" | "viewer_set_view" | "ui_navigate" | "model_workbench_open" | "model_workbench_asset_open_blender" | "model_workbench_asset_material_open_blender" | "model_workbench_open_blender" | "model_workbench_character_open"
                                        | "viewer_play_animation" | "viewer_pause_animation" | "viewer_seek_animation" | "viewer_rest_pose" | "viewer_select_part" | "export_recreate" | "export_create" | "blender_export" | "blender_job_cancel" | "guided_session_binding_repair") {
                                        return scope.call(t.name, a);
                                    }
                                    if required(a, "projectId")? != scope.id {
                                        return Err("The requested project does not match this session.".into());
                                    }
                                    if t.name == "ui_get_context" {
                                        return crate::ui_context_live::request(ui, &scope.root, &scope.id);
                                    }
                                    if matches!(t.name,"viewer_play_animation" | "viewer_pause_animation" | "viewer_seek_animation" | "viewer_rest_pose") {
                                        let action=match t.name {
                                            "viewer_play_animation"=>json!({"kind":"play","animation":required(a,"animation")?,
                                                "speedPermille":a.get("speed").map(|v|playback_milli(v,2000)).transpose()?.unwrap_or(1000)}),
                                            "viewer_pause_animation"=>json!({"kind":"pause"}),
                                            "viewer_seek_animation"=>json!({"kind":"seek","timeMs":playback_milli(&a["time"],u32::MAX)?}),
                                            _=>json!({"kind":"rest"}),
                                        };
                                        let command=serde_json::from_value::<crate::ui_context_live::PlaybackCommand>(
                                            json!({"id":a["commandId"],"target":a["comparisonTarget"],"action":action})
                                        ).map_err(|_| "Pass a current comparison playback target and an exact supported command.".to_string())?;
                                        return crate::ui_context_live::request_playback(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name=="model_workbench_character_open" {
                                        if a["characterId"]!=a["editorOpenTarget"]["characterId"]
                                            || a["artifactId"]!=a["editorOpenTarget"]["sourceSha256"] {
                                            return Err("Choose the exact Character and artifact shown in the current Workbench target.".into());
                                        }
                                        let command=serde_json::from_value::<crate::ui_context_live::EditorOpenCommand>(json!({
                                            "commandId":a["commandId"],"operationId":a["artifactId"],
                                            "workingSha256":"","editorOpenTarget":a["editorOpenTarget"],"inspectOnly":true
                                        })).map_err(|_|"Pass the exact live Character inspection target and artifact.")?;
                                        return crate::ui_context_live::request_editor_open(ui,&scope.root,&scope.id,command)
                                            .map_err(|e|e.replace(scope.root.to_string_lossy().as_ref(),"<project>"));
                                    }
                                    if t.name=="model_workbench_open_blender" {
                                        let command=serde_json::from_value::<crate::ui_context_live::EditorOpenCommand>(json!({
                                            "commandId":a["commandId"],"operationId":a["operationId"],
                                            "workingSha256":a["workingSha256"],"editorOpenTarget":a["editorOpenTarget"]
                                        })).map_err(|_|"Pass the exact live editor target, operation and working SHA-256.")?;
                                        return crate::ui_context_live::request_editor_open(ui,&scope.root,&scope.id,command)
                                            .map_err(|e|e.replace(scope.root.to_string_lossy().as_ref(),"<project>"));
                                    }
                                    if t.name=="blender_job_cancel" {
                                        let command=serde_json::from_value::<crate::ui_context_live::ExportCancelCommand>(
                                            json!({"commandId":a["commandId"],"exportCancelTarget":a["exportCancelTarget"]})
                                        ).map_err(|_|"Pass the exact live Blender export cancellation offer.")?;
                                        return crate::ui_context_live::request_export_cancel(ui,&scope.root,&scope.id,command);
                                    }
                                    if matches!(t.name,"export_create"|"blender_export") {
                                        let mut request=json!({"commandId":a["commandId"],"target":a["deliveryIssueTarget"],
                                            "expectedRevision":a["expectedRevision"],"finalGlbSha256":a["finalGlbSha256"]});
                                        if t.name=="blender_export" {
                                            let format=serde_json::from_value::<crate::ui_context_live::FinalSeparateFormat>(a["format"].clone())
                                                .map_err(|_|"Choose FBX or OBJ for a separate approved Character export.".to_string())?;
                                            request["separateFormat"]=json!(format);
                                        }
                                        let command = serde_json::from_value::<crate::ui_context_live::IssueFinalDelivery>(request)
                                            .map_err(|_| "Pass the exact live character target and approved final revision and GLB SHA-256.".to_string())?;
                                        return crate::ui_context_live::request_final_issue(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name == "export_recreate" {
                                        let command = serde_json::from_value::<crate::ui_context_live::RecoverFinalDelivery>(
                                            json!({"commandId":a["commandId"],"target":a["deliveryRecoveryTarget"],"deliveryId":a["deliveryId"]})
                                        ).map_err(|_| "Pass the exact live character target and saved delivery receipt.".to_string())?;
                                        return crate::ui_context_live::request_final_delivery(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name == "viewer_select_part" {
                                        let command = serde_json::from_value::<crate::ui_context_live::ScenePartCommand>(
                                            json!({"commandId":a["commandId"],"scene":a["sceneTarget"],"nodeIndex":a["nodeIndex"]})
                                        ).map_err(|_| "Pass a fresh scene target for the exact live model and node index.".to_string())?;
                                        return crate::ui_context_live::request_scene_part(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name == "model_workbench_asset_material_open_blender" {
                                        let command = serde_json::from_value::<crate::ui_context_live::MaterialEditorCommand>(json!({
                                            "commandId":a["commandId"],"geometry":a["moduleGeometryTarget"],
                                            "material":a["material"],
                                        })).map_err(|_|"Pass the live Geometry target and exact saved material operation.")?;
                                        return crate::ui_context_live::request_material_editor(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name == "model_workbench_asset_open_blender" {
                                        let command = serde_json::from_value::<crate::ui_context_live::ModulePanelCommand>(json!({
                                            "commandId":a["commandId"],"geometry":a["moduleGeometryTarget"],
                                            "itemId":a["assetItemId"],"artifactId":a["artifactId"],
                                            "managed":{"expectedCandidateId":a["expectedCandidateId"],"operationId":a["operationId"],
                                                "manifestSha256":a["manifestSha256"],"workingSha256":a["workingSha256"]},
                                        })).map_err(|_|"Pass the exact live Geometry target and managed Module operation.")?;
                                        return crate::ui_context_live::request_module_panel(ui,&scope.root,&scope.id,command);
                                    }
                                    if t.name == "model_workbench_open" {
                                        let command = serde_json::from_value::<crate::ui_context_live::ModulePanelCommand>(
                                            json!({"commandId":a["commandId"],"geometry":a["moduleGeometryTarget"],"itemId":a["assetItemId"],"artifactId":a["artifactId"]})
                                        ).map_err(|_| "Pass the exact authorized Geometry target and approved Module digest.".to_string())?;
                                        return crate::ui_context_live::request_module_panel(ui, &scope.root, &scope.id, command);
                                    }
                                    if t.name == "guided_session_binding_repair" {
                                        let command = first_send_recovery_navigation(a)?;
                                        if ui.is_none() {
                                            return Err("Enable navigation in the exact native Characters window first.".into());
                                        }
                                        let request = serde_json::from_value(json!({"projectId":a["projectId"],
                                            "characterId":a["characterId"],"expectedRevision":a["expectedRevision"],
                                            "expectedSourceSha256s":a["expectedSourceSha256s"]}))
                                            .map_err(|_| "Supply the exact Character revision and saved reference hashes.")?;
                                        let evidence = crate::production::production_session::binding_status_mcp(&scope.root,&scope.id,request)
                                            .map_err(|e|e.replace(scope.root.to_string_lossy().as_ref(),"<project>"))?;
                                        if evidence["nativeRecoveryAction"] != "verify-first-send-in-app" {
                                            return Err("There is no exact pending first-send to recover for this Character revision.".into());
                                        }
                                        let opened=crate::ui_context_live::request_navigation(ui,&scope.root,&scope.id,command)?;
                                        return Ok(json!({"status":"source-opened",
                                            "nativeAction":"verify-first-send-in-app","requiresNativeUserAction":true,
                                            "navigation":opened,"opensProvider":false,"resendsNote":false,"repairsBinding":false}));
                                    }
                                    if t.name == "ui_navigate" {
                                        let command = serde_json::from_value::<crate::ui_context_live::NavigationCommand>(
                                            json!({"id":a["commandId"],"target":a["screen"],"from":a["navigationTarget"],"production":a.get("productionTarget"),"asset":a.get("assetTarget")}),
                                        ).map_err(|_| "Pass the exact navigation target, a command UUID, and a supported screen.".to_string())?;
                                        return crate::ui_context_live::request_navigation(ui, &scope.root, &scope.id, command);
                                    }
                                    let command = serde_json::from_value::<crate::ui_context_live::CameraCommand>(
                                        json!({"id":a["commandId"],"preset":a["preset"],"target":a["cameraTarget"]}),
                                    ).map_err(|_| "Pass the exact camera target, a command UUID, and a supported preset.".to_string())?;
                                    crate::ui_context_live::request_camera(ui, &scope.root, &scope.id, command)
                                }) {
                                    Ok(data) => (json!({"ok":true,"data":data}), false),
                                    Err(message) => {
                                        (json!({"ok":false,"error":{"message":message}}), true)
                                    }
                                };
                            response(
                                id,
                                json!({"isError":failed,"content":[{"type":"text","text":payload.to_string()}]}),
                            )
                        }
                    }
                    _ => error(id, -32601, "Unsupported MCP method."),
                }
            }
        };
        send(&mut writer, &reply)?;
    }
    Ok(())
}
fn send(w: &mut impl Write, body: &J) -> R<()> {
    serde_json::to_writer(&mut *w, body).map_err(|e| e.to_string())?;
    w.write_all(b"\n")
        .and_then(|_| w.flush())
        .map_err(|e| e.to_string())
}

#[cfg(test)]
#[path = "project_mcp_source_add_tests.rs"]
mod source_add_tests;

#[cfg(test)]
#[path = "project_mcp_viewer_capture_tests.rs"]
mod viewer_capture_tests;

#[cfg(test)]
mod tests {
    use super::*;
    fn scope(p: &projects::Project) -> Scope {
        Scope {
            root: p.root.clone(),
            id: p.info.id.clone(),
        }
    }
    fn call(s: &Scope, name: &str, args: J) -> R<J> {
        s.call(name, args.as_object().unwrap())
    }

    #[test]
    fn plan_character_create_is_explicit_scoped_and_leaves_existing_selection() {
        use crate::{characters::Catalog, gallery::Gallery, production::Route};
        let temp = tempfile::tempdir().unwrap();
        let project = projects::Library::at(temp.path().join("native"))
            .create("North")
            .unwrap();
        let root = &project.root;
        let scoped = scope(&project);
        let initial = Catalog::default().create(root, "Aster").unwrap();
        let art = temp.path().join("source.png");
        image::RgbaImage::from_pixel(32, 24, image::Rgba([32, 68, 128, 255]))
            .save(&art)
            .unwrap();
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(root, None, &[art], Some("Front"), None)
            .unwrap();
        let image = gallery.get(&concept).unwrap();
        let (board, [plan_id, other_plan, task_id, sibling, gate]) = plan::Board::load(root)
            .unwrap()
            .update(root, |b| {
                let mut ids = [0; 5];
                for id in &mut ids {
                    *id = b.new_id()?;
                }
                let [plan_id, other_plan, task_id, sibling, gate] = ids;
                for id in [plan_id, other_plan] {
                    b.plans.push(plan::Plan {
                        id,
                        name: "Same plan name".into(),
                        ..Default::default()
                    });
                }
                b.tasks.extend([
                    plan::Task {
                        id: task_id,
                        name: "Aster".into(),
                        plan_id: Some(plan_id),
                        ..Default::default()
                    },
                    plan::Task {
                        id: sibling,
                        name: "Sibling".into(),
                        plan_id: Some(plan_id),
                        dependencies: vec![gate],
                        ..Default::default()
                    },
                    plan::Task {
                        id: gate,
                        name: "Take a reference photo".into(),
                        ..Default::default()
                    },
                ]);
                Ok(ids)
            })
            .unwrap();
        let linked = board
            .update_concept_link(root, board.revision(), task_id, Some(&concept))
            .unwrap();
        let digest = &image.images[0].sha256;
        let pinned = linked
            .update_source(
                root,
                linked.revision(),
                task_id,
                &concept,
                Some((digest, image.revision)),
            )
            .unwrap();
        let mut args = json!({"projectId":project.info.id,"id":scoped.id("plan",plan_id),"kind":"plan",
            "taskId":scoped.id("task",task_id),"intent":"character","mode":"create","name":"Aster",
            "conceptId":concept,"conceptRevision":image.revision,"imageSha256":digest,"expectedRevision":pinned.revision()});
        let create = |args| call(&scoped, "plan_start", args);
        assert!(
            create(args.clone())
                .unwrap_err()
                .contains("Take a reference photo")
        );
        assert_eq!(Catalog::open(root).unwrap(), initial);
        let (ready, ()) = pinned
            .update(root, |b| {
                b.task_mut(gate)?.status = plan::Status::Done;
                Ok(())
            })
            .unwrap();
        assert!(create(args.clone()).unwrap_err().contains("Plan changed"));
        args["expectedRevision"] = json!(ready.revision());
        for (f, value) in [
            ("id", json!(scoped.id("plan", other_plan))),
            ("characterId", json!(initial.active)),
            ("projectId", json!("project-otherOwner12")),
            ("imageSha256", json!("a".repeat(64))),
        ] {
            let mut denied = args.clone();
            denied[f] = value;
            assert!(create(denied).is_err());
        }
        assert_eq!(Catalog::open(root).unwrap(), initial);
        assert_eq!(plan::Board::load(root).unwrap(), ready);
        let created = create(args.clone()).unwrap();
        assert_eq!(created["created"], true);
        assert_eq!(created["startsGeneration"], false);
        let id = created["characterId"].as_str().unwrap();
        let result = Catalog::open(root).unwrap();
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.active, initial.active);
        assert_eq!(result.entries[0], initial.entries[0]);
        let card = result.get(id).unwrap();
        assert_eq!(card.name, "Aster");
        assert_eq!(card.references[0].digest(), digest.as_str());
        assert_eq!(Route::open(&card.path(root)).unwrap(), Route::default());
        let finished = plan::Board::load(root).unwrap();
        assert_eq!(
            finished.task(task_id).unwrap().character_id.as_deref(),
            Some(id)
        );
        assert_eq!(finished.task(sibling), ready.task(sibling));
        assert!(create(args.clone()).is_err());
        args["expectedRevision"] = json!(finished.revision());
        assert!(
            create(args)
                .unwrap_err()
                .contains("already has a character")
        );
        assert_eq!(Catalog::open(root).unwrap(), result);
        assert_eq!(plan::Board::load(root).unwrap(), finished);
        assert_eq!(Gallery::open(root).unwrap(), gallery);
    }

    #[test]
    fn plan_start_resumes_only_the_exact_linked_character_after_plan_prerequisites() {
        use crate::{characters::Catalog, gallery::Gallery, production::Route};
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("native"));
        let project = lib.create("North").unwrap();
        let project_scope = scope(&project);
        let foreign = lib.create("South").unwrap();
        let root = &project.root;
        let initial = Catalog::default().create(root, "Aster").unwrap();
        let character = initial.active.clone().unwrap();
        let initial = initial.create(root, "Aster").unwrap();
        let decoy = initial.active.clone().unwrap();
        let route_dir = initial.get(&character).unwrap().path(root);
        let initial_route = Route::open(&route_dir).unwrap();
        let art = temp.path().join("source.png");
        image::RgbaImage::from_pixel(32, 24, image::Rgba([32, 68, 128, 255]))
            .save(&art)
            .unwrap();
        let (gallery, concept) = Gallery::open(root)
            .unwrap()
            .import(root, None, &[art], Some("Front"), None)
            .unwrap();
        let entry = gallery.get(&concept).unwrap();
        let digest = &entry.images[0].sha256;
        let rev = entry.revision;

        let (board, [plan_id, other_plan, task_id, gate, sibling, outsider]) =
            plan::Board::load(root)
                .unwrap()
                .update(root, |b| {
                    let mut ids = [0; 6];
                    for id in &mut ids {
                        *id = b.new_id()?;
                    }
                    let [plan_id, other_plan, task_id, gate, sibling, outsider] = ids;
                    for id in [plan_id, other_plan] {
                        b.plans.push(plan::Plan {
                            id,
                            name: "Same name".into(),
                            ..Default::default()
                        });
                    }
                    b.tasks.extend([
                        plan::Task {
                            id: task_id,
                            name: "Aster".into(),
                            plan_id: Some(plan_id),
                            character_id: Some(character.clone()),
                            ..Default::default()
                        },
                        plan::Task {
                            id: gate,
                            name: "Read alley reference".into(),
                            ..Default::default()
                        },
                        plan::Task {
                            id: sibling,
                            name: "Second task".into(),
                            plan_id: Some(plan_id),
                            dependencies: vec![gate],
                            ..Default::default()
                        },
                        plan::Task {
                            id: outsider,
                            name: "Foreign task".into(),
                            plan_id: Some(other_plan),
                            ..Default::default()
                        },
                    ]);
                    Ok(ids)
                })
                .unwrap();
        let linked = board
            .update_concept_link(root, board.revision(), task_id, Some(&concept))
            .unwrap();
        let pinned = linked
            .update_source(
                root,
                linked.revision(),
                task_id,
                &concept,
                Some((digest, rev)),
            )
            .unwrap();
        let args = json!({"projectId":project.info.id,"kind":"plan","intent":"character","mode":"resume",
            "id":project_scope.id("plan",plan_id),"taskId":project_scope.id("task",task_id),
            "characterId":character,"conceptId":concept,"conceptRevision":rev,"imageSha256":digest,
            "expectedRevision":pinned.revision()});
        let check = |args| -> R<J> {
            let input = [
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"plan_start","arguments":args}}),
            ]
            .map(|r| r.to_string())
            .join("\n");
            let mut output = Vec::new();
            run(scope(&project), input.as_bytes(), &mut output)?;
            let line = std::str::from_utf8(&output)
                .unwrap()
                .lines()
                .last()
                .unwrap();
            let reply: J = serde_json::from_str(line).unwrap();
            assert_eq!(reply["id"], 2);
            let payload: J =
                serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap())
                    .unwrap();
            if reply["result"]["isError"] == true {
                Err(payload["error"]["message"].as_str().unwrap().to_string())
            } else {
                assert_eq!(payload["ok"], true);
                Ok(payload["data"].clone())
            }
        };
        assert!(
            check(args.clone())
                .unwrap_err()
                .contains("Read alley reference")
        );
        assert_eq!(Catalog::open(root).unwrap(), initial);
        let (ready, ()) = pinned
            .update(root, |b| {
                b.task_mut(gate)?.status = plan::Status::Done;
                Ok(())
            })
            .unwrap();
        assert!(check(args.clone()).unwrap_err().contains("Plan changed"));
        let mut args = args;
        args["expectedRevision"] = json!(ready.revision());
        let mut wrong = args.clone();
        wrong["id"] = json!(project_scope.id("plan", other_plan));
        assert!(check(wrong).unwrap_err().contains("not a member"));
        let mut wrong = args.clone();
        wrong["characterId"] = json!(decoy);
        assert!(check(wrong).is_err());
        let mut wrong = args.clone();
        wrong["taskId"] = json!(project_scope.id("task", outsider));
        assert!(check(wrong).is_err());
        let mut wrong = args.clone();
        wrong["mode"] = json!("create");
        assert!(check(wrong).is_err());
        assert!(call(&scope(&foreign), "plan_start", args.clone()).is_err());
        assert_eq!(Catalog::open(root).unwrap(), initial);

        let prepared = check(args.clone()).unwrap();
        assert_eq!(prepared["planId"], args["id"]);
        assert_eq!(prepared["taskId"], args["taskId"]);
        assert_eq!(prepared["characterId"], args["characterId"]);
        assert_eq!(prepared["referenceAdded"], true);
        let replay = check(args).unwrap();
        assert_eq!(replay["referenceAdded"], false);
        assert_eq!(replay["routeRevision"], prepared["routeRevision"]);
        let result = Catalog::open(root).unwrap();
        assert_eq!(result.entries.len(), 2);
        assert_eq!(result.active, Some(decoy.clone()));
        assert_eq!(result.get(&decoy), initial.get(&decoy));
        assert_eq!(
            result.get(&character).unwrap().references[0].digest(),
            digest.as_str()
        );
        assert_eq!(Route::open(&route_dir).unwrap(), initial_route);
        assert_eq!(plan::Board::load(root).unwrap(), ready);
        assert_eq!(ready.task(sibling).unwrap().dependencies, [gate]);
        assert_eq!(Gallery::open(root).unwrap(), gallery);
    }
    #[test]
    fn planner_mcp_is_durable_revision_checked_and_bound_to_one_project() {
        let home = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(home.path().join("native"));
        let a = lib.create("First").unwrap();
        let b = lib.create("Second").unwrap();
        let a = scope(&a);
        let b = scope(&b);
        let plan = call(
            &a,
            "plan_create",
            json!({"name":"Sprint","idempotencyKey":"same-request"}),
        )
        .unwrap();
        let retry = call(
            &a,
            "plan_create",
            json!({"name":"Sprint","idempotencyKey":"same-request"}),
        )
        .unwrap();
        assert_eq!(plan, retry);
        let task = call(
            &a,
            "task_create",
            json!({"name":"Gate","parentId":plan["id"],"idempotencyKey":"task-import"}),
        )
        .unwrap();
        let progress = call(
            &a,
            "task_update_progress",
            json!({"id":task["id"],"expectedRevision":task["revision"],"progress":57}),
        )
        .unwrap();
        assert_eq!(progress["data"]["progress"], 57);
        assert!(
            call(
                &a,
                "task_update_progress",
                json!({"id":task["id"],"expectedRevision":task["revision"],"progress":99})
            )
            .is_err()
        );
        let other = call(
            &b,
            "task_create",
            json!({"name":"Gate","idempotencyKey":"task-import"}),
        )
        .unwrap();
        assert_ne!(other["id"], task["id"]);
        assert!(
            call(
                &b,
                "task_update_progress",
                json!({"id":task["id"],"expectedRevision":other["revision"],"progress":99})
            )
            .is_err()
        );
        assert_eq!(
            call(&a, "task_list", json!({})).unwrap()[0]["data"]["progress"],
            57
        );
    }
    #[test]
    fn planner_mcp_appends_milestone_without_replacing_existing_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(tmp.path().join("projects"));
        let project = lib.create("Main").unwrap();
        let a = scope(&project);
        let p = call(&a, "plan_create", json!({"name":"Prototype"})).unwrap();
        let first = json!({"id":p["id"], "expectedRevision":p["revision"],
            "data":{"appendMilestone":{"name":"Combat prototype"}}});
        let one = call(&a, "plan_update", first.clone()).unwrap();
        let milestone = &one["data"]["milestones"][0];
        assert_eq!(milestone["name"],"Combat prototype");
        assert_eq!(milestone["progress"],0);
        assert!(call(&a, "plan_update", first).is_err());
        let mut second = json!({"id":p["id"], "expectedRevision":one["revision"],
            "data":{"appendMilestone":{"name":"Playtest"}}});
        let other = scope(&lib.create("Foreign").unwrap());
        assert!(call(&other, "plan_update", second.clone()).is_err());
        second["data"]["description"]=json!("do not replace");
        assert!(call(&a, "plan_update", second.clone()).is_err());
        second["data"].as_object_mut().unwrap().remove("description");
        let two = call(&a, "plan_update", second).unwrap();
        assert_eq!(two["data"]["milestones"][0],*milestone);
        assert_eq!(two["data"]["milestones"][1]["name"],"Playtest");
        assert_ne!(two["data"]["milestones"][1]["id"],milestone["id"]);
        assert_eq!(call(&scope(&project),"plan_list",json!({})).unwrap()[0],two);
    }

    #[test]
    fn planner_mcp_edits_one_scoped_milestone_without_bypassing_blockers() {
        let tmp = tempfile::tempdir().unwrap();
        let project=projects::Library::at(tmp.path().join("projects")).create("Main").unwrap();
        let a=scope(&project);
        let p=call(&a,"plan_create",json!({"name":"Prototype"})).unwrap();
        let create=|plan:&J,name|call(&a,"plan_update",json!({"id":plan["id"],"expectedRevision":plan["revision"],
            "data":{"appendMilestone":{"name":name}}})).unwrap();
        let p=create(&p,"Combat");
        let p=create(&p,"Playtest");
        let other=call(&a,"plan_create",json!({"name":"Side project"})).unwrap();
        let other=create(&other,"Other");
        let m=&p["data"]["milestones"];
        let (combat,playtest)=(&m[0]["id"],&m[1]["id"]);
        let read=|| call(&a,"plan_list",json!({})).unwrap();
        let patch=|rev:&J,row:J|call(&a,"plan_update",json!({"id":p["id"],"expectedRevision":rev,"data":{"milestones":[row]}}));
        let rev=&other["revision"];
        let original=read();
        assert!(patch(rev,json!({"id":playtest,"dependencies":[other["data"]["milestones"][0]["id"]]})).is_err());
        assert!(patch(rev,json!({"id":playtest,"dependencies":[combat,combat]})).is_err());
        assert!(patch(rev,json!({"id":playtest,"dueDate":"2027-02-29"})).is_err());
        assert_eq!(read(),original);
        let accepted=patch(rev,json!({"id":playtest,"name":"First playtest","dueDate":"2028-02-29",
            "priority":"High","dependencies":[combat],"progress":25})).unwrap();
        let rows=&accepted["data"]["milestones"];
        assert_eq!(rows[0],m[0]);
        assert_eq!(rows[1]["name"],"First playtest");
        assert_eq!(rows[1]["dueDate"],"2028-02-29");
        assert_eq!(rows[1]["priority"],"High");
        assert_eq!(rows[1]["progress"],25);
        assert_eq!(rows[1]["dependencies"],json!([combat]));
        let fresh=&accepted["revision"];
        assert!(patch(rev,json!({"id":playtest,"progress":99})).is_err());
        assert!(patch(fresh,json!({"id":combat,"dependencies":[playtest]})).is_err());
        assert!(patch(fresh,json!({"id":playtest,"progress":100})).is_err());
        let reopened=call(&scope(&project),"plan_list",json!({})).unwrap();
        assert_eq!(reopened.as_array().unwrap().iter().find(|row|row["id"]==p["id"]),Some(&accepted));
        let completed=patch(fresh,json!({"id":combat,"progress":100})).unwrap();
        let final_plan=patch(&completed["revision"],json!({"id":playtest,"progress":100})).unwrap();
        assert_eq!(final_plan["data"]["milestones"][1]["progress"],100);
    }

    #[test]
    fn managed_blender_open_wire_refuses_headless_foreign_and_arbitrary_paths() {
        let root=tempfile::tempdir().unwrap();
        let project=projects::Library::at(root.path().join("projects")).create("Headless editor refusal").unwrap();
        let target=json!({"projectId":project.info.id,"windowInstance":uuid::Uuid::new_v4(),
            "characterId":"character-Test01","cardGeneration":2,"revision":8,"sourceSha256":"a".repeat(64),"proof":uuid::Uuid::new_v4()});
        let args=json!({"projectId":project.info.id,"commandId":uuid::Uuid::new_v4(),"editorOpenTarget":target.clone(),
            "operationId":"b".repeat(64),"workingSha256":"c".repeat(64)});
        let mut forged=args.clone();forged["path"]=json!("/never/open.blend");
        let mut other=args.clone();other["projectId"]=json!("another-project");
        let before=std::fs::read_dir(&project.root).unwrap().map(|e|e.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let mut frames=vec![
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
        ];
        for (i,arguments) in [args,forged,other].into_iter().enumerate(){
            frames.push(json!({"jsonrpc":"2.0","id":2+i,"method":"tools/call",
                "params":{"name":"model_workbench_open_blender","arguments":arguments}}));
        }
        let inspect=json!({"projectId":project.info.id,"commandId":uuid::Uuid::new_v4(),
            "characterId":"character-Test01","artifactId":"a".repeat(64),"editorOpenTarget":target});
        let mut forged=inspect.clone();forged["characterId"]=json!("character-Decoy1");
        let mut path=inspect.clone();path["path"]=json!("/never/open.blend");
        for (i,arguments) in [inspect,forged,path].into_iter().enumerate(){
            frames.push(json!({"jsonrpc":"2.0","id":5+i,"method":"tools/call",
                "params":{"name":"model_workbench_character_open","arguments":arguments}}));
        }
        let input=frames.iter().map(|v|v.to_string()+"\n").collect::<String>();
        let mut output=Vec::new();
        run(scope(&project),input.as_bytes(),&mut output).unwrap();
        let replies=std::str::from_utf8(&output).unwrap().lines().skip(1)
            .map(|s|serde_json::from_str::<J>(s).unwrap()).collect::<Vec<_>>();
        assert_eq!(replies.len(),6);
        for (reply,reason) in replies.iter().zip(["exact project window","Unknown argument: path","project does not match","exact project window","Choose the exact Character","Unknown argument: path"]){
            assert_eq!(reply["result"]["isError"],true,"{reply}");
            assert!(reply.to_string().contains(reason),"{reply}");
            assert!(!reply.to_string().contains("awaiting-user-confirmation"));
        }
        assert_eq!(before,std::fs::read_dir(&project.root).unwrap().map(|e|e.unwrap().file_name()).collect());
    }

    #[test]
    fn blender_cancel_wire_rejects_headless_and_arbitrary_process_arguments() {
        let root=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(root.path().join("projects"));
        let project=lib.create("Headless Blender cancel refusal").unwrap();
        let target=json!({"projectId":project.info.id,"windowInstance":uuid::Uuid::new_v4(),
            "characterId":"character-Test01","cardGeneration":2,"revision":8,
            "jobId":uuid::Uuid::new_v4(),"proof":uuid::Uuid::new_v4()});
        let args=json!({"projectId":project.info.id,"commandId":uuid::Uuid::new_v4(),"exportCancelTarget":target});
        let mut forged=args.clone();forged["pid"]=json!(12345);
        let mut other=args.clone();other["projectId"]=json!("another-project");
        let frames=[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"blender_job_cancel","arguments":args}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"blender_job_cancel","arguments":forged}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"blender_job_cancel","arguments":other}}),
        ];
        let input=frames.iter().map(|v|v.to_string()+"\n").collect::<String>();
        let mut output=Vec::new();
        run(scope(&project),input.as_bytes(),&mut output).unwrap();
        let replies=std::str::from_utf8(&output).unwrap().lines().skip(1)
            .map(|s|serde_json::from_str::<J>(s).unwrap()).collect::<Vec<_>>();
        assert_eq!(replies.len(),3);
        for (reply,expected) in replies.iter().zip(["exact project window","Unknown argument: pid","project does not match"]){
            assert_eq!(reply["result"]["isError"],true,"{reply}");
            assert!(reply.to_string().contains(expected),"{reply}");
            assert!(!reply.to_string().contains("awaiting-user-confirmation"));
        }
    }

    #[test]
    fn first_send_repair_stdio_refuses_closed_window_and_a_supplied_session(){
        let temp=tempfile::tempdir().unwrap();
        let project=projects::Library::at(temp.path().join("projects")).create("No live recovery window").unwrap();
        let contents=||std::fs::read_dir(&project.root).unwrap().map(|entry|entry.unwrap().file_name())
            .collect::<std::collections::BTreeSet<_>>();
        let before=contents();
        let args=json!({"projectId":project.info.id,"characterId":"character-abc123","expectedRevision":0,
            "expectedSourceSha256s":[],"commandId":uuid::Uuid::new_v4(),
            "navigationTarget":{"projectId":project.info.id,"windowInstance":uuid::Uuid::new_v4(),
                "screen":"characters","screenProof":uuid::Uuid::new_v4()}});
        let mut claimed=args.clone();
        claimed["sessionId"]=json!(uuid::Uuid::new_v4());
        let frames=[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"guided_session_binding_repair","arguments":args}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"guided_session_binding_repair","arguments":claimed}}),
        ];
        let input=frames.iter().map(|frame|frame.to_string()+"\n").collect::<String>();
        let mut output=Vec::new();
        run(scope(&project),input.as_bytes(),&mut output).unwrap();
        let replies=std::str::from_utf8(&output).unwrap().lines().skip(1)
            .map(|line|serde_json::from_str::<J>(line).unwrap()).collect::<Vec<_>>();
        assert_eq!(replies.len(),2);
        for (reply,error) in replies.iter().zip(["Enable navigation in the exact native Characters window first","Unknown argument: sessionId"]) {
            assert_eq!(reply["result"]["isError"],true,"{reply}");
            assert!(reply.to_string().contains(error),"{reply}");
        }
        assert_eq!(contents(),before);
    }

    #[test]
    fn separate_blender_export_over_stdio_never_writes_without_live_native_confirmation() {
        let root=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(root.path().join("projects"));
        let project=lib.create("Headless export refusal").unwrap();
        let existing=std::fs::read_dir(&project.root).unwrap().map(|p|p.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>();
        let target=json!({"projectId":project.info.id,"windowInstance":uuid::Uuid::new_v4(),
            "characterId":"character-Test01","cardGeneration":2,"proof":uuid::Uuid::new_v4()});
        let args=json!({"projectId":project.info.id,"commandId":uuid::Uuid::new_v4(),"expectedRevision":21,
            "finalGlbSha256":"a".repeat(64),"deliveryIssueTarget":target,"format":"fbx"});
        let mut invalid=args.clone();invalid["format"]=json!("glb");
        let mut forged=args.clone();forged["targetPath"]=json!("/never/write");
        let frames=[
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"blender_export","arguments":args}}),
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"blender_export","arguments":invalid}}),
            json!({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"blender_export","arguments":forged}}),
        ];
        let input=frames.iter().map(|x|x.to_string()+"\n").collect::<String>();
        let mut output=Vec::new();
        run(scope(&project),input.as_bytes(),&mut output).unwrap();
        let replies=std::str::from_utf8(&output).unwrap().lines().skip(1)
            .map(|s|serde_json::from_str::<J>(s).unwrap()).collect::<Vec<_>>();
        assert_eq!(replies.len(),3);
        for (r,error) in replies.iter().zip(["","Choose FBX or OBJ","Unknown argument: targetPath"]) {
            assert_eq!(r["result"]["isError"],true,"{r}");
            if !error.is_empty(){assert!(r.to_string().contains(error),"{r}");}
        }
        assert_eq!(std::fs::read_dir(&project.root).unwrap().map(|p|p.unwrap().file_name()).collect::<std::collections::BTreeSet<_>>(),existing);
    }

    #[test]
    fn registered_asset_glb_over_stdio_preserves_selection_and_exact_receipt() {
        use crate::assets_catalog::{Catalog,Kind,tests::triangle};
        use std::fs;
        let tmp=tempfile::tempdir().unwrap();
        let library=projects::Library::at(tmp.path().join("app"));
        let project=library.create("Registered native Asset fixture").unwrap();
        let (initial,_)=Catalog::default().add(&project.root,"Existing.glb",Kind::Prop,&triangle(1.)).unwrap();
        let picked=initial.active.clone();
        let inbox=project.root.join("production-model-inbox");
        fs::create_dir(&inbox).unwrap();
        let input=inbox.join("Window.glb");
        let original=triangle(2.);
        fs::write(&input,&original).unwrap();
        let digest=format!("{:x}",Sha256::digest(&original));
        let path=project.root.join(crate::assets_catalog::INDEX);
        let before=fs::read(&path).unwrap();
        let import=|p:&projects::Project,args:J| {
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":"asset_register","arguments":args}}),
            ];
            let input=frames.iter().map(|x|x.to_string()+"\n").collect::<String>();
            let mut output=Vec::new();
            run(scope(p),input.as_bytes(),&mut output).unwrap();
            let result=serde_json::from_str::<J>(std::str::from_utf8(&output).unwrap().lines().nth(1).unwrap()).unwrap();
            serde_json::from_str::<J>(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let exact=json!({"projectId":project.info.id,"relativePath":"production-model-inbox/Window.glb",
            "expectedSha256":digest,"kind":"modular","name":"North window","idempotencyKey":"initial-north-window"});
        for (k,v) in [("projectId",json!("project-elsewhere")),("relativePath",json!("production-model-inbox/../Window.glb")),
                      ("expectedSha256",json!("a".repeat(64)))] {
            let mut wrong=exact.clone(); wrong[k]=v;
            assert_eq!(import(&project,wrong)["ok"],false);
            assert_eq!(fs::read(&path).unwrap(),before);
        }
        let created=import(&project,exact.clone());
        assert_eq!(created["ok"],true,"{created}");
        assert_eq!(created["data"]["created"],true);
        assert_eq!(created["data"]["selectionChanged"],false);
        assert_eq!(created["data"]["exportApprovalChanged"],false);
        let id=created["data"]["assetId"].as_str().unwrap();
        let after=Catalog::open(&project.root).unwrap();
        assert_eq!(after.active,picked);
        assert_eq!(after.entries.len(),2);
        let asset=after.get(id).unwrap();
        assert_eq!(asset.name,"North window");
        assert_eq!(asset.kind,Kind::Modular);
        let folder=asset.path(&project.root);
        let review=crate::viewer_inspect::review(&project.root,&folder).unwrap();
        let original_revision=review.current.as_ref().unwrap();
        assert_eq!(original_revision.id(),digest);
        assert_eq!(fs::read(original_revision.path(&folder)).unwrap(),original);
        assert!(asset.preview_path(&project.root,&digest).is_file());
        assert!(!asset.export_ready(&review));
        let index_bytes=fs::read(&path).unwrap();
        let mut wrong=exact.clone();wrong["name"]=json!("Wrong name");
        assert_eq!(import(&project,wrong)["ok"],false);
        let mut duplicate=exact.clone();duplicate["idempotencyKey"]=json!("new-key-for-same-bytes");
        assert_eq!(import(&project,duplicate)["ok"],false);
        assert_eq!(fs::read(&path).unwrap(),index_bytes);
        fs::remove_file(&input).unwrap();
        let replay=import(&project,exact.clone());
        assert_eq!(replay["data"]["created"],false);
        assert_eq!(replay["data"]["assetId"],id);
        let evolving=review.stage(&folder,"New version.glb",&triangle(3.)).unwrap().0
            .accept(&folder).unwrap();
        assert_eq!(evolving.previous.as_ref().unwrap().id(),digest);
        assert_eq!(import(&project,exact.clone())["data"]["assetId"],id);
        let backup=library.backup(&project,None).unwrap();
        let restored=library.restore(&backup).unwrap();
        let mut portable=exact.clone();portable["projectId"]=json!(restored.info.id);
        assert_eq!(import(&restored,portable)["data"]["assetId"],id);
        let mut damaged=original;damaged[10]^=1;
        fs::write(original_revision.path(&folder),&damaged).unwrap();
        assert_eq!(import(&project,exact)["ok"],false);
        assert_eq!(fs::read(original_revision.path(&folder)).unwrap(),damaged);
        assert_eq!(fs::read(&path).unwrap(),index_bytes);
    }

    #[test]
    fn registered_reference_import_over_stdio_never_redirects_replays_or_damaged_media() {
        use sha2::{Digest,Sha256};
        let tmp=tempfile::tempdir().unwrap();
        let lib=projects::Library::at(tmp.path().join("app"));
        let project=lib.create("Registered Gallery fixture").unwrap();
        let dir=project.root.join("gallery-inbox");
        std::fs::create_dir(&dir).unwrap();
        let file=dir.join("castle.png");
        image::RgbaImage::from_pixel(16,16,image::Rgba([91,37,128,255])).save(&file).unwrap();
        let bytes=std::fs::read(&file).unwrap();
        let sha=format!("{:x}",Sha256::digest(&bytes));
        let import=|p:&projects::Project, args:J| {
            let frames=[
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
                json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
                json!({"jsonrpc":"2.0","id":2,"method":"tools/call",
                    "params":{"name":"reference_import","arguments":args}}),
            ];
            let input=frames.iter().map(|x|x.to_string()+"\n").collect::<String>();
            let mut output=Vec::new();
            run(scope(p),input.as_bytes(),&mut output).unwrap();
            let result=serde_json::from_str::<J>(std::str::from_utf8(&output).unwrap().lines().nth(1).unwrap()).unwrap();
            serde_json::from_str::<J>(result["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
        };
        let exact=json!({"projectId":project.info.id,"fileName":"castle.png","expectedSha256":sha,"idempotencyKey":"reference-castle-0001"});
        let ref_index=project.root.join(crate::gallery::INDEX);
        let mut other=exact.clone();
        other["projectId"]=json!("project-decoy");
        let mut bad_hash=exact.clone();
        bad_hash["expectedSha256"]=json!("0".repeat(64));
        let mut bad_path=exact.clone();
        bad_path["fileName"]=json!("../castle.png");
        for refused in [other,bad_hash,bad_path] {
            assert_eq!(import(&project,refused)["ok"],false);
            assert!(!ref_index.exists());
        }
        let fresh=import(&project,exact.clone());
        assert_eq!(fresh["ok"],true,"{fresh}");
        assert_eq!(fresh["data"]["created"],true);
        assert_eq!(fresh["data"]["concept"]["name"],"castle");
        let id=fresh["data"]["concept"]["id"].as_str().unwrap();
        assert_eq!(fresh["data"]["concept"]["images"][0]["sha256"],sha);
        assert_eq!(std::fs::read(&file).unwrap(),bytes);
        let before=std::fs::read(&ref_index).unwrap();
        let mut conflict=exact.clone();
        conflict["fileName"]=json!("other.png");
        assert_eq!(import(&project,conflict)["ok"],false);
        std::fs::remove_file(&file).unwrap();
        let replay=import(&project,exact.clone());
        assert_eq!(replay["data"]["concept"]["id"],id);
        assert_eq!(replay["data"]["replayed"],true);
        assert_eq!(std::fs::read(&ref_index).unwrap(),before);
        let reopened=crate::gallery::Gallery::open_owned(&project.root).unwrap();
        let concept=reopened.get(id).unwrap();
        assert_eq!(reopened.concepts.len(),1);
        let backup=lib.backup(&project,None).unwrap();
        let replica=lib.restore(&backup).unwrap();
        let mut restored_request=exact.clone();
        restored_request["projectId"]=json!(replica.info.id);
        let restored=import(&replica,restored_request);
        assert_eq!(restored["data"]["concept"]["id"],id);
        assert_eq!(restored["data"]["replayed"],true);
        let original=concept.images[0].path(&project.root);
        let mut changed=bytes.clone();
        changed[10]^=1;
        std::fs::write(&original,&changed).unwrap();
        assert_eq!(import(&project,exact)["ok"],false);
        assert_eq!(std::fs::read(&original).unwrap(),changed);
        assert_eq!(std::fs::read(&ref_index).unwrap(),before);
    }

    #[test]
    fn stdio_advertises_exact_handlers_and_rejects_private_or_unported_calls() {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("native"));
        let a = lib.create("Scope").unwrap();
        let mut out = Vec::new();
        run(scope(&a),&br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}
{"jsonrpc":"2.0","method":"notifications/initialized"}
{"jsonrpc":"2.0","id":2,"method":"tools/list"}
{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"task_list","arguments":{"path":"/tmp/elsewhere"}}}
{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"notebook_open","arguments":{}}}
{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"project_get_status","arguments":{}}}
"#[..],&mut out).unwrap();
        let replies = std::str::from_utf8(&out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str::<J>(l).unwrap())
            .collect::<Vec<_>>();
        let names = replies[1]["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["name"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(names.len(), catalog().len());
        assert!(names.contains(&"unity_report_publish"));
        assert!(names.contains(&"unity_report_create"));
        assert!(names.contains(&"unity_report_attach"));
        assert!(names.contains(&"viewer_inspect"));
        assert!(names.contains(&"texture_annotation_get"));
        assert!(names.contains(&"review_list_versions"));
        assert!(names.contains(&"review_get_manifest"));
        assert!(names.contains(&"model_workbench_submit_correction"));
        assert!(!names.contains(&"model_workbench_review"));
        assert!(names.contains(&"artifact_list_versions"));
        assert!(names.contains(&"artifact_get_manifest"));
        assert!(names.contains(&"guided_rig_handoff_verify"));
        assert!(names.contains(&"guided_rig_handoff_prepare"));
        assert!(names.contains(&"guided_rig_return_verify"));
        assert!(names.contains(&"guided_color_view_stage"));
        assert!(names.contains(&"guided_view_batch_stage"));
        assert!(names.contains(&"guided_context_ack"));
        assert!(names.contains(&"guided_mesh_pair_stage"));
        assert!(names.contains(&"guided_mesh_slot_stage"));
        assert!(names.contains(&"guided_components_list"));
        assert!(names.contains(&"guided_handoff_inspect"));
        assert!(names.contains(&"guided_handoff_prepare"));
        assert!(names.contains(&"guided_export_prepare"));
        assert!(names.contains(&"guided_weight_prepare"));
        assert!(names.contains(&"guided_head_fit_run"));
        assert!(names.contains(&"guided_surface_run"));
        assert!(names.contains(&"guided_material_audit"));
        assert!(names.contains(&"guided_candidates_list"));
        assert!(names.contains(&"guided_manual_image_prompts_context"));
        assert!(names.contains(&"guided_manual_image_prompts_save"));
        assert!(names.contains(&"guided_candidate_restore"));
        assert!(names.contains(&"guided_mesh_zip_stage"));
        assert!(names.contains(&"guided_mesh_zip_list"));
        assert!(names.contains(&"guided_validate"));
        assert!(names.contains(&"guided_rig_return_stage"));
        assert!(names.contains(&"asset_job_image_context"));
        assert!(names.contains(&"asset_job_image_stage"));
        assert!(names.contains(&"asset_job_delete_preview"));
        assert!(names.contains(&"asset_job_restore"));
        assert!(names.contains(&"gallery_import"));
        assert!(!names.contains(&"notebook_open"));
        assert!(names.contains(&"blender_export"));
        assert_eq!(replies[2]["result"]["isError"], true);
        assert_eq!(replies[3]["error"]["code"], -32602);
        let result =
            serde_json::from_str::<J>(replies[4]["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(result["data"]["counts"]["task"], 0);
    }
    #[test]
    #[ignore = "requires an exact embedded Base Color and Normal GLB fixture"]
    fn saved_texture_note_stdio_reads_only_the_pinned_native_pixel() {
        use crate::{
            assets_catalog::{Catalog, Kind},
            workbench::{MapRole, managed_maps},
            workbench_asset::Request,
            workbench_asset_notes::{Book, INDEX},
            workbench_map_notes::{Edit, ImagePoint},
            workspace::Slot,
        };
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("native"));
        let p = lib.create("Exact saved pixel").unwrap();
        let raw = std::fs::read(std::env::var_os("AETHERFLOW_QA_ASSET_MAP_GLB").unwrap()).unwrap();
        let (catalog, v1) = Catalog::default().add(&p.root, "Same.glb", Kind::Prop, &raw).unwrap();
        let (catalog, _) = catalog.add(&p.root, "Same.glb", Kind::Prop, &raw).unwrap();
        let digest = v1.current.as_ref().unwrap().id();
        let id = &catalog.entries[0].id;
        let decoy = &catalog.entries[1].id;
        let (open, _) = Request {
            root: p.root.clone(), asset: id.clone(), slot: Slot::Current, digest: digest.into(),
        }.open().unwrap();
        let map = managed_maps(&open).unwrap().into_iter()
            .find(|m| m.request.channel == MapRole::BaseColor).unwrap();
        Book::load(&open).unwrap().write(&open, &map, Edit::Add(
            ImagePoint { u: 0.3, v: 0.5 }, "Color edge".into()
        )).unwrap();
        let before = std::fs::read(p.root.join(INDEX)).unwrap();
        let common = json!({"projectId":p.info.id,"assetId":id,"slot":"current","expectedSha256":digest});
        let mut good = common.clone();
        good["noteId"] = json!(1);
        let mut wrong_card = good.clone();
        wrong_card["assetId"] = json!(decoy);
        let mut wrong_slot = good.clone();
        wrong_slot["slot"] = json!("candidate");
        let mut legacy = common.clone();
        legacy["operationId"] = json!("not-a-note");
        let mut missing = good.clone();
        missing["noteId"] = json!(2);

        let mut frames = vec![
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18"}}),
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}),
        ];
        for (i, (name, args)) in [
            ("texture_annotation_list", common), ("texture_annotation_get", good),
            ("texture_annotation_get", wrong_card), ("texture_annotation_get", wrong_slot),
            ("texture_annotation_get", legacy), ("texture_annotation_get", missing),
        ].into_iter().enumerate() {
            frames.push(json!({"jsonrpc":"2.0","id":i+3,"method":"tools/call",
                "params":{"name":name,"arguments":args}}));
        }
        let input = frames.iter().map(|f| f.to_string() + "\n").collect::<String>();
        let mut output = Vec::new();
        run(scope(&p), input.as_bytes(), &mut output).unwrap();
        let replies: Vec<J> = std::str::from_utf8(&output).unwrap().lines()
            .map(|s| serde_json::from_str(s).unwrap()).collect();
        let tool = replies[1]["result"]["tools"].as_array().unwrap().iter()
            .find(|t| t["name"] == "texture_annotation_get").unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], true);
        let body = |i: usize| serde_json::from_str::<J>(
            replies[i]["result"]["content"][0]["text"].as_str().unwrap()
        ).unwrap();
        assert_eq!(body(2)["data"]["notes"][0], body(3)["data"]["note"]);
        assert_eq!(body(3)["data"]["note"]["text"], "Color edge");
        for (i, expected) in [(4, "exact asset slot"), (5, "verify the asset"),
            (6, "Unknown argument"), (7, "exact asset slot")] {
            assert_eq!(replies[i]["result"]["isError"], true, "{:?}", replies[i]);
            assert!(body(i)["error"]["message"].as_str().unwrap().contains(expected), "{}", body(i));
        }
        assert_eq!(std::fs::read(p.root.join(INDEX)).unwrap(), before);
    }

    #[test]
    fn files_outside_inbox_are_not_read() {
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("native"));
        let p = lib.create("Scope").unwrap();
        let s = scope(&p);
        let inbox = s.root.join("unity-evidence-inbox");
        std::fs::create_dir(&inbox).unwrap();
        std::fs::write(inbox.join("image.png"), b"fixture").unwrap();
        std::fs::write(s.root.join("outside.png"), b"not evidence").unwrap();
        assert!(s.evidence(Path::new("image.png")).is_ok());
        assert!(s.evidence(Path::new("../outside.png")).is_err());
        assert!(s.evidence(&s.root.join("outside.png")).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(s.root.join("outside.png"), inbox.join("jump.png")).unwrap();
            assert!(s.evidence(Path::new("jump.png")).is_err());
        }
    }
}

#[cfg(test)]
#[path = "project_mcp_review_tests.rs"]
mod review_tests;

#[cfg(test)]
#[path = "project_mcp_character_archive_tests.rs"]
mod character_archive_tests;

#[cfg(test)]
#[path = "project_mcp_character_create_tests.rs"]
mod character_create_tests;
