use super::*;
use crate::asset_studio_jobs::INDEX;
use image::{Rgb, RgbImage, Rgba, RgbaImage};

struct Fixture {
    temp: tempfile::TempDir,
    library: projects::Library,
    project: projects::Project,
    draft: Draft,
    ids: [Uuid; 3],
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().unwrap();
        let library = projects::Library::at(temp.path().join("app"));
        let project = library.create("Exact review queue").unwrap();
        let (root, pid) = (&project.root, project.info.id.as_str());
        let source = temp.path().join("source.png");
        RgbImage::from_pixel(41, 27, Rgb([92, 56, 114]))
            .save(&source)
            .unwrap();
        let draft = create_with_local_source(
            root,
            pid,
            "Review queue".into(),
            "Keep the exact selected views.".into(),
            Mode::PropSet,
            ImageMode::Manual,
            &source,
        )
        .unwrap();
        let draft = set_stage(root, pid, &draft, Stage::Composition).unwrap();
        let request = json!({
            "projectId":pid,"id":draft.id,"expectedRevision":revision(&draft, pid, b"workflow"),
            "items":[
                {"name":"Same · Арка","route":"module","viewType":"wall","depthEnabled":true},
                {"name":"Same · Арка","route":"shared-prop","views":["side","front"],"depthEnabled":true},
                {"name":"Берёза","route":"foliage"}
            ],
        });
        submit(root, pid, serde_json::from_value(request).unwrap()).unwrap();
        let pending = open_drafts(root, pid).unwrap().remove(0);
        let draft = review(root, pid, &pending, Decision::Accept).unwrap();
        let draft = set_stage(root, pid, &draft, Stage::Images).unwrap();
        let ids = std::array::from_fn(|i| retained_items(&draft)[i].id.unwrap());
        Self {
            temp,
            library,
            project,
            draft,
            ids,
        }
    }

    fn root(&self) -> &Path {
        &self.project.root
    }

    fn pid(&self) -> &str {
        &self.project.info.id
    }

    fn lane(&self, lane: Lane) -> Snapshot {
        list(self.root(), self.pid(), &self.draft.id, lane).unwrap()
    }

    fn show(&self, lane: Lane, key: &Key) -> Inspection {
        inspect(self.root(), self.pid(), &self.draft, lane, key).unwrap()
    }

    fn commit(&mut self, ticket: &Ticket, decision: Decision) {
        self.draft = decide(self.root(), self.pid(), ticket, decision).unwrap();
    }

    fn color(
        &mut self,
        master: usize,
        role: &str,
        name: &str,
        rgb: [u8; 3],
        accept: bool,
    ) -> (Uuid, PathBuf) {
        let input = self.temp.path().join(name);
        RgbImage::from_pixel(38, 29, Rgb(rgb)).save(&input).unwrap();
        let target = request::Target {
            item_id: self.ids[master],
            role: role.into(),
        };
        let (shown, _) = candidate::open(self.root(), self.pid(), &self.draft, target).unwrap();
        let result =
            candidate::import(self.root(), self.pid(), &self.draft, &shown, &input).unwrap();
        assert!(result.added);
        let key = result.card.latest.unwrap().key;
        self.draft = if accept {
            candidate::review_pending(
                self.root(),
                self.pid(),
                &result.draft,
                &shown,
                &key,
                Decision::Accept,
            )
            .unwrap()
            .0
        } else {
            result.draft
        };
        (key.id(), input)
    }

    fn depth(&mut self, master: usize, role: &str, name: &str, shade: u8, accept: bool) -> Uuid {
        let input = self.temp.path().join(name);
        let mut pixels = RgbaImage::from_pixel(36, 36, Rgba([0, 0, 0, 255]));
        for y in 4..32 {
            for x in 4..32 {
                let gray = shade + (x + y) as u8;
                pixels.put_pixel(x, y, Rgba([gray, gray, gray, 255]));
            }
        }
        pixels.save(&input).unwrap();
        let target = depth_request::Target {
            item_id: self.ids[master],
            role: role.into(),
        };
        let shown = depth_request::prepare(self.root(), self.pid(), &self.draft, target).unwrap();
        let (draft, shown, added) =
            depth_candidate::import(self.root(), self.pid(), &self.draft, &shown, &input).unwrap();
        assert!(added);
        let raw = serde_json::to_value(&draft).unwrap();
        let id = Uuid::parse_str(
            raw["depthCandidates"].as_array().unwrap().last().unwrap()["id"]
                .as_str()
                .unwrap(),
        )
        .unwrap();
        let displayed =
            depth_candidate::open_review(self.root(), self.pid(), &draft, &shown).unwrap();
        let key = displayed.pending.unwrap().unwrap().key;
        self.draft = if accept {
            depth_candidate::review_pending(
                self.root(),
                self.pid(),
                &draft,
                &shown,
                &key,
                Decision::Accept,
            )
            .unwrap()
            .0
        } else {
            draft
        };
        id
    }
}

fn files(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    fn visit(root: &Path, dir: &Path, files: &mut BTreeMap<PathBuf, Vec<u8>>) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                visit(root, &path, files);
            } else {
                files.insert(
                    path.strip_prefix(root).unwrap().into(),
                    fs::read(&path).unwrap(),
                );
            }
        }
    }
    let mut result = BTreeMap::new();
    visit(root, root, &mut result);
    result
}

fn media(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut result = files(root);
    result.remove(Path::new(INDEX));
    result
}

fn key(snapshot: &Snapshot, id: Uuid) -> Key {
    snapshot
        .rows
        .iter()
        .find(|r| r.pending.key.id == id)
        .unwrap()
        .pending
        .key
        .clone()
}

fn row(draft: &Draft, category: &str, id: Uuid) -> Value {
    let encoded = serde_json::to_value(draft).unwrap();
    encoded[category]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == json!(id))
        .unwrap()
        .clone()
}

fn location(f: &Fixture, category: &str, id: Uuid) -> PathBuf {
    let index = row(&f.draft, category, id);
    let dig = index["sha256"].as_str().unwrap();
    let files = if category == "depthCandidates" {
        f.draft.depth_candidates.backup_files(f.root(), &f.draft.id)
    } else {
        f.draft.color_candidates.backup_files(f.root(), &f.draft.id)
    }
    .unwrap();
    f.root()
        .join(&files.iter().find(|(_, d)| d == dig).unwrap().0)
}

#[test]
fn image_review_queue_catalog_then_role_order_verifies_only_the_exact_view() {
    let mut f = Fixture::new();
    let roles = [
        (0, "image:front", "front.jpeg"),
        (0, "image:side", "side.png"),
        (1, "image:front", "prop-front.webp"),
        (1, "image:side", "prop-side.jpeg"),
        (2, "foliage:front", "leaf-front.png"),
        (2, "foliage:back", "leaf-back.webp"),
        (2, "foliage:side", "leaf-side.png"),
        (2, "foliage:top", "leaf-top.png"),
    ];
    let mut keys = BTreeMap::new();
    for (i, (master, role, file)) in roles.iter().enumerate().rev() {
        let result = f.color(*master, role, file, [60, 100 + i as u8 * 12, 144], false);
        keys.insert((*master, *role), result);
    }
    fs::remove_file(f.root().join(LOCK)).unwrap();
    let before = files(f.root());
    let snapshot = f.lane(Lane::Color);
    assert_eq!(snapshot.rows.len(), roles.len());
    for ((master, role, _), row) in roles.into_iter().zip(&snapshot.rows) {
        let (id, input) = &keys[&(master, role)];
        assert_eq!(
            (
                row.pending.key.item,
                row.pending.key.role.as_str(),
                row.pending.key.id
            ),
            (f.ids[master], role, *id)
        );
        assert!(row.issue.is_none());
        let shown = f.show(Lane::Color, &row.pending.key);
        assert_eq!(shown.image.id, *id);
        assert_eq!(
            shown.image.pixels,
            image::open(input).unwrap().thumbnail(768, 768).to_rgba8()
        );
        assert!(shown.ticket.accepts);
        assert!(shown.comparison.is_none());
    }
    assert_eq!(snapshot.rows[0].item_name, snapshot.rows[2].item_name);
    assert_ne!(
        snapshot.rows[0].pending.key.item,
        snapshot.rows[2].pending.key.item
    );
    assert!(f.lane(Lane::Depth).rows.is_empty());
    assert_eq!(files(f.root()), before);
    assert!(!f.root().join(LOCK).exists());
    let a = &snapshot.rows[0].pending.key;
    for wrong in [
        Key {
            id: Uuid::new_v4(),
            ..a.clone()
        },
        Key {
            item: f.ids[1],
            ..a.clone()
        },
        Key {
            sha256: "0".repeat(64),
            ..a.clone()
        },
        Key {
            lineage: "0".repeat(64),
            ..a.clone()
        },
    ] {
        assert!(inspect(f.root(), f.pid(), &f.draft, Lane::Color, &wrong).is_err());
    }
    assert!(inspect(f.root(), f.pid(), &f.draft, Lane::Depth, a).is_err());
    let other = Fixture::new();
    assert!(inspect(other.root(), other.pid(), &other.draft, Lane::Color, a).is_err());
    let proof = f.show(Lane::Color, a).ticket;
    assert!(decide(other.root(), other.pid(), &proof, Decision::Reject).is_err());
    assert_eq!(files(f.root()), before);
}

#[test]
fn image_review_queue_rejects_exact_older_rival_then_accepts_fresh_survivor_only() {
    let mut f = Fixture::new();
    let (old_color, _) = f.color(0, "image:front", "original.png", [85, 155, 48], true);
    f.color(0, "image:side", "side.png", [70, 47, 28], true);
    let front = f.depth(0, "depth:front", "front-old.png", 45, true);
    let side = f.depth(0, "depth:side", "side-old.png", 100, true);
    let earlier = f.depth(0, "depth:front", "front-pending.png", 135, false);
    let (first, _) = f.color(0, "image:front", "replacement-a.jpeg", [10, 87, 203], false);
    let (winner, new_pixels) =
        f.color(0, "image:front", "replacement-b.webp", [63, 23, 147], false);
    let initial_depth = serde_json::to_value(&f.draft).unwrap()["depthCandidates"].clone();
    let snapshot = f.lane(Lane::Color);
    let expected_ids = if first < winner {
        [first, winner]
    } else {
        [winner, first]
    };
    assert_eq!(
        snapshot
            .rows
            .iter()
            .map(|r| r.pending.key.id)
            .collect::<Vec<_>>(),
        expected_ids
    );
    let a = f.show(Lane::Color, &key(&snapshot, first));
    let b = f.show(Lane::Color, &key(&snapshot, winner));
    assert_eq!(a.comparison.as_ref().unwrap().id, old_color);
    assert_eq!(b.comparison.as_ref().unwrap().id, old_color);
    assert!(!a.ticket.accepts && !b.ticket.accepts);
    assert_eq!(
        b.image.pixels,
        image::open(new_pixels)
            .unwrap()
            .thumbnail(768, 768)
            .to_rgba8()
    );
    let before = files(f.root());
    for proof in [&a.ticket, &b.ticket] {
        assert_eq!(
            decide(f.root(), f.pid(), proof, Decision::Accept).unwrap_err(),
            AMBIGUOUS
        );
    }
    assert_eq!(files(f.root()), before);
    let old_files = media(f.root());
    f.commit(&a.ticket, Decision::Reject);
    assert_eq!(
        row(&f.draft, "colorCandidates", first)["status"],
        "rejected"
    );
    assert_eq!(
        row(&f.draft, "colorCandidates", winner)["status"],
        "pending"
    );
    assert_eq!(row(&f.draft, "colorCandidates", old_color)["active"], true);
    assert_eq!(
        serde_json::to_value(&f.draft).unwrap()["depthCandidates"],
        initial_depth
    );
    assert_eq!(media(f.root()), old_files);
    let rejected = files(f.root());
    assert!(decide(f.root(), f.pid(), &b.ticket, Decision::Accept).is_err());
    assert_eq!(files(f.root()), rejected);
    let fresh = f.lane(Lane::Color);
    assert_eq!(fresh.rows.len(), 1);
    let exact = f.show(Lane::Color, &key(&fresh, winner));
    assert!(exact.ticket.accepts);
    f.commit(&exact.ticket, Decision::Accept);
    assert_eq!(row(&f.draft, "colorCandidates", winner)["active"], true);
    assert_eq!(
        row(&f.draft, "colorCandidates", old_color)["status"],
        "accepted"
    );
    assert!(row(&f.draft, "colorCandidates", old_color)["active"].is_null());
    assert!(row(&f.draft, "depthCandidates", front)["active"].is_null());
    assert_eq!(
        row(&f.draft, "depthCandidates", front)["status"],
        "accepted"
    );
    assert_eq!(row(&f.draft, "depthCandidates", side)["active"], true);
    assert_eq!(media(f.root()), old_files);
    assert!(f.lane(Lane::Color).rows.is_empty());
    let depth = f.lane(Lane::Depth);
    assert_eq!(depth.rows[0].pending.key.id, earlier);
    assert!(depth.rows[0].issue.unwrap().contains("earlier"));
    assert!(
        inspect(
            f.root(),
            f.pid(),
            &f.draft,
            Lane::Depth,
            &depth.rows[0].pending.key
        )
        .is_err()
    );
    assert_eq!(f.draft.stage, Stage::Images);
    let portable = f
        .library
        .restore(&f.library.backup(&f.project, None).unwrap())
        .unwrap();
    let reread = list(&portable.root, &portable.info.id, &f.draft.id, Lane::Depth).unwrap();
    assert_eq!(reread.draft, f.draft);
    assert_eq!(reread.rows[0].pending.key, depth.rows[0].pending.key);
    assert_eq!(reread.rows[0].issue, depth.rows[0].issue);
    assert!(!portable.root.join(LOCK).exists());

    // Missing historical bytes cannot turn earlier lineage into a live rival
    // or make a separate intact current singleton undecidable.
    let stale_file = location(&f, "depthCandidates", earlier);
    fs::remove_file(stale_file).unwrap();
    let fresh_depth = f.depth(0, "depth:front", "front-current.png", 90, false);
    let updated = f.lane(Lane::Depth);
    assert_eq!(updated.rows.len(), 2);
    assert!(
        updated
            .rows
            .iter()
            .find(|r| r.pending.key.id == earlier)
            .unwrap()
            .issue
            .is_some()
    );
    assert!(
        f.show(Lane::Depth, &key(&updated, fresh_depth))
            .ticket
            .accepts
    );
}

#[test]
fn image_review_queue_exact_depth_pair_custody_and_disputed_originals() {
    let mut f = Fixture::new();
    let (color, _) = f.color(0, "image:front", "approved.webp", [137, 65, 17], true);
    let depth = f.depth(0, "depth:front", "approved-depth.png", 40, true);
    let first = f.depth(0, "depth:front", "first-depth.png", 70, false);
    let later = f.depth(0, "depth:front", "later-depth.png", 95, false);
    let (other, _) = f.color(1, "image:front", "other.png", [13, 184, 20], true);
    let another_depth = f.depth(1, "depth:front", "other-depth.png", 60, false);
    let later_file = location(&f, "depthCandidates", later);
    let color_file = location(&f, "colorCandidates", color);
    let snapshot = f.lane(Lane::Depth);
    assert_eq!(snapshot.rows.len(), 3);
    assert_eq!(snapshot.rows.last().unwrap().pending.key.id, another_depth);
    assert_eq!(
        f.show(Lane::Depth, &key(&snapshot, another_depth))
            .comparison
            .unwrap()
            .id,
        other
    );
    let a = f.show(Lane::Depth, &key(&snapshot, first));
    assert_eq!(a.comparison.as_ref().unwrap().id, color);
    assert_eq!(a.prior_depth.as_ref().unwrap().id, depth);
    assert_eq!(a.image.pixels.get_pixel(10, 11).0, [91, 91, 91, 255]);
    assert!(!a.ticket.accepts);
    let later_bytes = fs::read(&later_file).unwrap();
    fs::remove_file(&later_file).unwrap();
    let before = files(f.root());
    let snapshot = f.lane(Lane::Depth);
    assert!(snapshot.rows.iter().all(|r| r.issue.is_none()));
    assert!(
        inspect(
            f.root(),
            f.pid(),
            &f.draft,
            Lane::Depth,
            &key(&snapshot, later)
        )
        .is_err()
    );
    assert!(!f.show(Lane::Depth, &key(&snapshot, first)).ticket.accepts);
    assert_eq!(files(f.root()), before);
    fs::write(&later_file, later_bytes).unwrap();
    let color_bytes = fs::read(&color_file).unwrap();
    let mut broken = color_bytes.clone();
    broken[12] ^= 1;
    fs::write(&color_file, broken).unwrap();
    let damaged = files(f.root());
    assert!(decide(f.root(), f.pid(), &a.ticket, Decision::Reject).is_err());
    assert!(
        inspect(
            f.root(),
            f.pid(),
            &f.draft,
            Lane::Depth,
            &key(&snapshot, first)
        )
        .is_err()
    );
    assert_eq!(files(f.root()), damaged);
    fs::write(&color_file, color_bytes).unwrap();
    let checked = f.show(Lane::Depth, &key(&snapshot, first));
    let media_before = media(f.root());
    f.commit(&checked.ticket, Decision::Reject);
    assert_eq!(
        row(&f.draft, "depthCandidates", first)["status"],
        "rejected"
    );
    assert_eq!(row(&f.draft, "depthCandidates", depth)["active"], true);
    assert_eq!(row(&f.draft, "depthCandidates", later)["status"], "pending");
    let updated = f.lane(Lane::Depth);
    let reviewed = f.show(Lane::Depth, &key(&updated, later));
    assert!(reviewed.ticket.accepts);
    f.commit(&reviewed.ticket, Decision::Accept);
    assert_eq!(row(&f.draft, "depthCandidates", later)["active"], true);
    assert_eq!(
        row(&f.draft, "depthCandidates", another_depth)["status"],
        "pending"
    );
    assert_eq!(row(&f.draft, "colorCandidates", color)["active"], true);
    assert_eq!(media(f.root()), media_before);
}

#[test]
fn image_review_queue_never_retargets_a_new_id_even_with_identical_original() {
    let mut f = Fixture::new();
    let (selected, _) = f.color(1, "image:front", "same.png", [132, 45, 28], false);
    let before = f.lane(Lane::Color);
    let old = key(&before, selected);
    let shown = f.show(Lane::Color, &old);
    let replacement = Uuid::new_v4();
    let path = f.root().join(INDEX);
    let mut receipt: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    // Controlled same-byte external replacement in the synthetic project.
    receipt["drafts"][0]["colorCandidates"][0]["id"] = json!(replacement);
    fs::write(path, serde_json::to_vec_pretty(&receipt).unwrap()).unwrap();
    let after = files(f.root());
    for decision in [Decision::Accept, Decision::Reject] {
        assert!(decide(f.root(), f.pid(), &shown.ticket, decision).is_err());
    }
    let fresh = f.lane(Lane::Color);
    let new = key(&fresh, replacement);
    assert_eq!(old.sha256, new.sha256);
    assert_eq!(old.lineage, new.lineage);
    assert_ne!(old.id, new.id);
    assert!(inspect(f.root(), f.pid(), &fresh.draft, Lane::Color, &old).is_err());
    assert!(
        inspect(f.root(), f.pid(), &fresh.draft, Lane::Color, &new)
            .unwrap()
            .ticket
            .accepts
    );
    assert_eq!(files(f.root()), after);
}
