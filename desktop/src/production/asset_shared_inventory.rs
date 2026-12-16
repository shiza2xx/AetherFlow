//! Proof and compact paging for the trusted Blender whole-source inventory.
use super::{
    asset_shared_verify::{SharedModelAudit, SurfaceMode, run_checked_source},
    *,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) const MAX_COMPONENTS: usize = 8192;
pub(crate) const MAX_FACES: usize = 750_000;
const MAX_MATERIALS: usize = 512;
const MAX_PAGE_BYTES: usize = 512 * 1024;

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Inventory {
    objects: Vec<Object>,
    components: Vec<Component>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Object {
    object: String,
    face_count: u32,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Component {
    component_id: String,
    object: String,
    face_indices: Vec<u32>,
    face_count: u32,
    bounds: Bounds,
    materials: Vec<Option<String>>,
}

impl Component {
    pub(super) fn face_scope(&self) -> (&str, &[u32], [f64; 3], [f64; 3]) {
        (
            &self.component_id,
            &self.face_indices,
            self.bounds.min,
            self.bounds.max,
        )
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds {
    min: [f64; 3],
    max: [f64; 3],
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BlenderReport {
    schema_version: u8,
    mode: String,
    ok: bool,
    autoexec: String,
    source_hash: String,
    outputs: [Value; 0],
    inventory_objects: Vec<Object>,
    components: Vec<Component>,
}

pub(crate) fn component_id_valid(id: &str) -> bool {
    id.len() == 24
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn label(value: &str) -> bool {
    !value.is_empty()
        && value.chars().count() <= 255
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '/' | '\\'))
}

// Match Python's compact json.dumps default ensure_ascii=True, including
// paired UTF-16 surrogates for non-BMP Blender names, without renaming them.
fn component_id(sha256: &str, object: &str, faces: &[u32]) -> String {
    let escaped = serde_json::to_string(object).expect("a Blender object label is serializable");
    let mut ascii = String::with_capacity(escaped.len());
    for unit in escaped.encode_utf16() {
        if unit > 0x7e {
            std::fmt::Write::write_fmt(&mut ascii, format_args!("\\u{unit:04x}"))
                .expect("writing an object label to String is infallible");
        } else {
            ascii.push(char::from(unit as u8));
        }
    }
    let mut hash = Sha256::new();
    hash.update(b"[\"");
    hash.update(sha256);
    hash.update(b"\",");
    hash.update(ascii.as_bytes());
    hash.update(b",");
    hash.update(serde_json::to_vec(faces).expect("Blender face indices are serializable"));
    hash.update(b"]");
    format!("{:x}", hash.finalize())[..24].to_owned()
}

impl Inventory {
    pub(crate) fn count(&self) -> usize {
        self.components.len()
    }

    pub(crate) fn contains_components(&self, ids: &[String]) -> bool {
        ids.iter()
            .all(|id| self.components.iter().any(|row| row.component_id == *id))
    }

    pub(super) fn same_components(&self, candidate: &[Component]) -> bool {
        self.components == candidate
    }

    pub(super) fn rows(&self) -> &[Component] {
        &self.components
    }

    pub(crate) fn dimensions(&self) -> (u64, u64) {
        (
            self.objects.len() as u64,
            self.objects
                .iter()
                .map(|obj| u64::from(obj.face_count))
                .sum(),
        )
    }

    pub(crate) fn validate(&self, source_sha256: &str, audit: &SharedModelAudit) -> R<()> {
        const MALFORMED: &str = "Malformed or incomplete Blender component inventory.";
        if !valid_digest(source_sha256)
            || !audit.valid()
            || self.dimensions() != audit.source_counts()
            || self.objects.len() > MAX_COMPONENTS
            || !(1..=MAX_COMPONENTS).contains(&self.components.len())
        {
            return Err(MALFORMED.into());
        }
        let mut coverage = HashMap::with_capacity(self.objects.len());
        for obj in &self.objects {
            if !label(&obj.object)
                || obj.face_count == 0
                || coverage
                    .insert(
                        obj.object.as_str(),
                        (vec![false; obj.face_count as usize], 0usize, None),
                    )
                    .is_some()
            {
                return Err(MALFORMED.into());
            }
        }
        let mut ids = HashSet::new();
        let mut checked_faces = 0usize;
        for row in &self.components {
            let Some((seen, count, materials)) = coverage.get_mut(row.object.as_str()) else {
                return Err(MALFORMED.into());
            };
            if row.face_count == 0
                || row.face_indices.len() != row.face_count as usize
                || row.face_indices.len() > seen.len()
                || row.face_indices.windows(2).any(|f| f[0] >= f[1])
                || row
                    .bounds
                    .min
                    .iter()
                    .zip(row.bounds.max.iter())
                    .any(|(lo, hi)| !lo.is_finite() || !hi.is_finite() || lo > hi)
                || row.materials.len() > MAX_MATERIALS
                || row.materials.iter().flatten().any(|m| !label(m))
                || materials.is_some_and(|original| original != &row.materials)
                || !component_id_valid(&row.component_id)
                || !ids.insert(&row.component_id)
                || row.component_id != component_id(source_sha256, &row.object, &row.face_indices)
            {
                return Err(MALFORMED.into());
            }
            for index in &row.face_indices {
                let Some(mark) = seen.get_mut(*index as usize) else {
                    return Err(MALFORMED.into());
                };
                if std::mem::replace(mark, true) {
                    return Err(MALFORMED.into());
                }
            }
            *count += row.face_indices.len();
            checked_faces += row.face_indices.len();
            *materials = Some(&row.materials);
        }
        if checked_faces > MAX_FACES
            || checked_faces as u64 != audit.source_counts().1
            || coverage
                .values()
                .any(|(seen, count, _)| seen.len() != *count)
        {
            return Err(MALFORMED.into());
        }
        Ok(())
    }

    pub(crate) fn page(
        &self,
        exact: Option<&str>,
        offset: usize,
        limit: usize,
        face_offset: usize,
        face_limit: usize,
    ) -> R<(usize, Vec<Value>)> {
        let matched = || {
            self.components
                .iter()
                .filter(|c| exact.is_none_or(|id| c.component_id == id))
        };
        let total = matched().count();
        let rows: Vec<_> = matched()
            .skip(offset)
            .take(limit)
            .map(|row| {
                let mut result = json!({
                    "componentId":row.component_id, "object":row.object, "faceCount":row.face_count,
                    "bounds":row.bounds, "materials":row.materials,
                });
                if exact.is_some() {
                    let start = face_offset.min(row.face_indices.len());
                    let end = start.saturating_add(face_limit).min(row.face_indices.len());
                    result["faceOffset"] = json!(face_offset);
                    result["faceIndices"] = json!(&row.face_indices[start..end]);
                }
                result
            })
            .collect();
        if serde_json::to_vec(&rows).map_err(err)?.len() > MAX_PAGE_BYTES {
            return Err("Inventory page is too large. Request fewer component rows.".into());
        }
        Ok((total, rows))
    }
}

fn check_report(raw: &[u8], expected: &str, audit: &SharedModelAudit) -> R<Inventory> {
    let report: BlenderReport =
        serde_json::from_slice(raw).map_err(|_| "Invalid Blender shared inventory report.")?;
    if report.schema_version != 1
        || report.mode != "inventory"
        || !report.ok
        || report.autoexec != "disabled"
        || report.source_hash != expected
        || !report.outputs.is_empty()
    {
        return Err("Blender inventory did not verify this exact registered GLB.".into());
    }
    let inventory = Inventory {
        objects: report.inventory_objects,
        components: report.components,
    };
    inventory.validate(expected, audit)?;
    Ok(inventory)
}

pub(crate) fn inventory_shared_model(
    file: File,
    bytes: u64,
    sha256: &str,
    audit: &SharedModelAudit,
) -> R<(Inventory, String)> {
    let report = run_checked_source(file, bytes, sha256, SurfaceMode::Inventory)?;
    Ok((check_report(&report.bytes, sha256, audit)?, report.sha256))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audit() -> SharedModelAudit {
        serde_json::from_value(json!({"reportSha256":"2".repeat(64),"meshCount":2,
            "faceCount":4,"geometryFingerprint":"3".repeat(64)}))
        .unwrap()
    }

    fn report() -> (String, Value) {
        let sha = "a".repeat(64);
        let row = |name: &str, faces: &[u32]| {
            json!({
                "componentId":component_id(&sha,name,faces),"object":name,"faceCount":faces.len(),
                "faceIndices":faces, "materials":[null,"Paint"],
                "bounds":{"min":[-1,0,0],"max":[1,2,3]},
            })
        };
        let value = json!({
            "schemaVersion":1,"mode":"inventory","ok":true,"autoexec":"disabled","sourceHash":sha,
            "outputs":[], "inventoryObjects":[{"object":"Лампа 🕯","faceCount":3},{"object":"Barrel","faceCount":1}],
            "components":[row("Лампа 🕯",&[0,2]),row("Лампа 🕯",&[1]),row("Barrel",&[0])],
        });
        (sha, value)
    }

    #[test]
    fn inventory_exact_legacy_id_uses_python_unicode_encoding() {
        assert_eq!(
            component_id(&"a".repeat(64), "Лампа 🕯", &[0, 1, 21]),
            "d2050dfb77d42d42739097f6"
        );
    }

    #[test]
    fn inventory_report_rejects_wrong_source_identity_overlap_bounds_and_object_ranges() {
        let (sha, good) = report();
        let check = |raw: &Value| check_report(&serde_json::to_vec(raw).unwrap(), &sha, &audit());
        let valid = check(&good).unwrap();
        let (count, page) = valid.page(None, 0, 3, 0, 100).unwrap();
        assert_eq!(count, 3);
        assert!(page.iter().all(|v| v.get("faceIndices").is_none()));
        let id = page[0]["componentId"].as_str().unwrap();
        assert_eq!(
            valid.page(Some(id), 0, 50, 1, 1).unwrap().1[0]["faceIndices"],
            json!([2])
        );

        for (key, value) in [
            ("sourceHash", json!("d".repeat(64))),
            ("mode", json!("inspect")),
            ("autoexec", json!("enabled")),
            ("outputs", json!([{"path":"forbidden.glb"}])),
            (
                "inventoryObjects",
                json!([{"object":"Лампа 🕯","faceCount":2},{"object":"Barrel","faceCount":2}]),
            ),
        ] {
            let mut bad = good.clone();
            bad[key] = value;
            assert!(check(&bad).is_err(), "{key}");
        }
        for (index, key, value) in [
            (0, "componentId", json!("0".repeat(24))),
            (0, "faceCount", json!(7)),
            (0, "bounds", json!({"min":[4,0,0],"max":[1,1,1]})),
            (0, "materials", json!([r"C:\\secret\\texture.png"])),
            (1, "object", json!("Near match")),
        ] {
            let mut bad = good.clone();
            bad["components"][index][key] = value;
            assert!(check(&bad).is_err(), "{key}");
        }
        for face in [0, 3] {
            let mut bad = good.clone();
            let row = &mut bad["components"][1];
            row["faceIndices"] = json!([face]);
            row["componentId"] = json!(component_id(&sha, "Лампа 🕯", &[face]));
            // Correct digest but duplicate ownership or out of its object range.
            assert!(check(&bad).is_err(), "{face}");
        }
        let mut short = good.clone();
        short["components"].as_array_mut().unwrap().remove(1);
        assert!(check(&short).is_err());
        let mut reversed = good;
        reversed["components"][0]["faceIndices"] = json!([2, 0]);
        reversed["components"][0]["componentId"] = json!(component_id(&sha, "Лампа 🕯", &[2, 0]));
        assert!(check(&reversed).is_err());
    }
}
