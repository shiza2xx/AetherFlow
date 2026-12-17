//! Detached receipts for the exact, once-approved native final bundle.
//! Local only: they never register a destination or grant approval.
use super::{write_final_package, *};
use crate::{characters, projects};

pub(crate) const INDEX: &str = "final-deliveries.json";
const MAX_INDEX: u64 = 128 * 1024;
const MAX_DELIVERIES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FinalDelivery {
    pub id: String,
    pub revision: u64,
    members: [Artifact; 3],
}

impl FinalDelivery {
    pub(crate) fn glb(&self) -> &Artifact {
        &self.members[0]
    }

    pub(crate) fn recovery_metadata(&self) -> serde_json::Value {
        let [glb,blend,report]=&self.members;
        serde_json::json!({
            "id":self.id,"issuedRouteRevision":self.revision,
            "files":[{"role":"game-glb","sha256":glb.sha256,"bytes":glb.bytes},
                {"role":"editable-blend","sha256":blend.sha256,"bytes":blend.bytes},
                {"role":"validation-report","sha256":report.sha256,"bytes":report.bytes}],
            "retainedReceipt":true,"destinationKnown":false,"availability":"verify-on-copy"
        })
    }

    fn from_approved(card: &str, revision: u64, members: [Artifact; 3]) -> R<Self> {
        let id = digest(&serde_json::to_vec(&(1, card, revision, &members)).map_err(err)?);
        Ok(Self {
            id,
            revision,
            members,
        })
    }

    fn verify(&self, card: &str, dir: &Path, route: &Route) -> R<()> {
        self.validate(card, route)?;
        for member in &self.members {
            check_artifact(dir, member)?;
        }
        Ok(())
    }

    fn validate(&self, card: &str, route: &Route) -> R<()> {
        if self.revision == 0
            || self.revision > route.revision
            || self.id != Self::from_approved(card, self.revision, self.members.clone())?.id
        {
            return Err("The delivery receipt does not match these exact files.".into());
        }
        route.registered_package_members(&self.members)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Book {
    format: u32,
    deliveries: Vec<FinalDelivery>,
}

fn read_book(root: &Path, card: &str, route: &Route) -> R<(Book, Option<String>)> {
    if !characters::valid_id(card) {
        return Err("Open one exact native character.".into());
    }
    let member = Path::new("characters").join(card).join(INDEX);
    let Some(meta) = projects::checked(root, &member)? else {
        return Ok((
            Book {
                format: 1,
                deliveries: Vec::new(),
            },
            None,
        ));
    };
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_INDEX {
        return Err("The final delivery registry is unsafe or too large.".into());
    }
    let mut bytes = vec![];
    let (_, sha) = projects::stream(
        projects::open_regular_member(root, &member)?,
        &mut bytes,
        meta.len(),
    )?;
    let book: Book = serde_json::from_slice(&bytes).map_err(err)?;
    let mut known = std::collections::BTreeSet::new();
    if book.format != 1
        || book.deliveries.len() > MAX_DELIVERIES
        || book.deliveries.iter().any(|r| !known.insert(&r.id))
    {
        return Err("Invalid final delivery registry.".into());
    }
    for delivery in &book.deliveries {
        delivery.validate(card, route)?;
    }
    Ok((book, Some(sha)))
}

impl Book {
    fn write(&self, dir: &Path) -> R<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(err)?;
        if bytes.len() as u64 > MAX_INDEX {
            return Err("Final delivery registry is full.".into());
        }
        let mut f = tempfile::NamedTempFile::new_in(dir).map_err(err)?;
        f.write_all(&bytes).map_err(err)?;
        f.as_file().sync_all().map_err(err)?;
        f.persist(dir.join(INDEX)).map_err(err)?;
        sync_dir(dir);
        Ok(())
    }
}

fn managed(root: &Path, project: &str, card: &str) -> R<PathBuf> {
    let (canonical, found) = projects::inspect_project(root)?;
    if root != canonical || project != found.id {
        return Err("The final delivery belongs to another project.".into());
    }
    characters::check_link_target(root, card)?;
    Ok(root.join("characters").join(card))
}

pub(crate) fn final_deliveries(root: &Path, project: &str, card: &str) -> R<Vec<FinalDelivery>> {
    let dir = managed(root, project, card)?;
    let route = Route::open(&dir)?;
    let (book, _) = read_book(root, card, &route)?;
    Ok(book.deliveries)
}

pub(crate) fn final_delivery_backup(
    root: &Path,
    card: &str,
    route: &Route,
) -> R<Option<(PathBuf, String)>> {
    let (_, sha) = read_book(root, card, route)?;
    Ok(sha.map(|sha| (Path::new("characters").join(card).join(INDEX), sha)))
}

fn destination(root: &Path, path: &Path) -> R<PathBuf> {
    let resolved = dir_for_export(path)?;
    if resolved.starts_with(root) {
        return Err("Choose an existing folder outside this project.".into());
    }
    Ok(resolved)
}

fn publish(root: &Path, dir: &Path, dest: &Path, row: &FinalDelivery) -> R<PathBuf> {
    let [glb, blend, report] = &row.members;
    crate::production::manual_view_prompts::publish_final_copy(root, dest, |stage| {
        write_final_package(stage, dir, [glb, blend, report])
    })
}

impl Route {
    pub(crate) fn issue_final_delivery(
        &self,
        root: &Path,
        project: &str,
        card: &str,
        path: &Path,
    ) -> R<PathBuf> {
        let dir = managed(root, project, card)?;
        let dest = destination(root, path)?;
        let _lock = self.guard(&dir)?;
        if self.completed != 16 {
            return Err("Approve the verified final candidate before saving it.".into());
        }
        self.verify_final(&dir)?;
        let c = self.final_candidate().ok_or("Missing final candidate.")?;
        let master = &self
            .weight_candidate()
            .ok_or("Missing approved weight master.")?
            .model;
        let row = FinalDelivery::from_approved(
            card,
            self.revision,
            [c.glb.clone(), master.clone(), c.report.clone()],
        )?;
        row.validate(card, self)?;
        let (mut book, _) = read_book(root, card, self)?;
        if !book.deliveries.iter().any(|old| old.members == row.members) {
            if book.deliveries.len() >= MAX_DELIVERIES {
                return Err("This card's saved final deliveries are full.".into());
            }
            book.deliveries.insert(0, row.clone());
            book.write(&dir)?;
        }
        publish(root, &dir, &dest, &row).map_err(|e| {
            format!("{e} The exact delivery is retained; choose Save copy to try again.")
        })
    }

    pub(crate) fn recover_final_delivery(
        &self,
        root: &Path,
        project: &str,
        card: &str,
        id: &str,
        path: &Path,
    ) -> R<PathBuf> {
        let dir = managed(root, project, card)?;
        let dest = destination(root, path)?;
        let _lock = self.guard(&dir)?;
        let (book, _) = read_book(root, card, self)?;
        let row = book
            .deliveries
            .into_iter()
            .find(|row| row.id == id)
            .ok_or("That saved delivery does not belong to this character.")?;
        row.verify(card, &dir, self)?;
        publish(root, &dir, &dest, &row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_delivery_ids_distinguish_exact_package_card_and_original_revision() {
        let artifact = |extension: &str, data: &[u8]| Artifact {
            sha256: digest(data),
            original: format!("same.{extension}"),
            extension: extension.into(),
            bytes: data.len() as u64,
            triangles: (extension == "glb").then_some(4),
        };
        let row = [
            artifact("glb", b"first geometry"),
            artifact("blend", b"editable master"),
            artifact("json", b"verified report"),
        ];
        let a = FinalDelivery::from_approved("character-Same01", 15, row.clone()).unwrap();
        let retry = FinalDelivery::from_approved("character-Same01", 22, row.clone()).unwrap();
        let other = FinalDelivery::from_approved("character-Same02", 15, row.clone()).unwrap();
        let second = FinalDelivery::from_approved(
            "character-Same01",
            15,
            [
                artifact("glb", b"second geometry"),
                row[1].clone(),
                row[2].clone(),
            ],
        )
        .unwrap();
        assert_ne!(a.id, retry.id);
        assert_ne!(a.id, other.id);
        assert_ne!(a.id, second.id);
        assert_eq!(a.revision, 15);
        assert_eq!(a.glb(), &row[0]);
    }
}
