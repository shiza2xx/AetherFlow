//! Local delivery of original-size texture masks; no edits to an asset.
use crate::{
    asset_layout, projects,
    workbench::{ManagedMap, MapRole},
    workbench_asset::Opened,
    workbench_asset_notes::Book,
    workbench_brush::{self, Stroke},
    workspace::Slot,
};
use image::{ExtendedColorType, ImageEncoder, ImageFormat, ImageReader, RgbaImage};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::{BufWriter, Cursor, Read, Write},
    path::{Path, PathBuf},
};

const MAX_MAP_PIXELS: u64 = 16_777_216;
const MAX_BATCH_PIXELS: u64 = 32 * 1024 * 1024;
const MAX_OUTPUT: u64 = 100 * 1024 * 1024;
const MAX_MAPS: usize = 16;
type R<T> = Result<T, String>;

#[derive(Debug)]
pub struct Package {
    pub folder: PathBuf,
    pub count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Attachment {
    path: String,
    bytes: u64,
    sha256: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Target<'a> {
    material_index: usize,
    material: &'a str,
    channel: MapRole,
    image_index: usize,
    image: &'a str,
    tex_coord: u32,
    color_space: &'a str,
    width: u32,
    height: u32,
    selected_pixels: usize,
    strokes: &'a [Stroke],
    original: Attachment,
    marked: Attachment,
    mask: Attachment,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn readback(root: &Path, name: &str, budget: &mut u64) -> R<(Attachment, Vec<u8>)> {
    let file = projects::open_regular_member(root, Path::new(name))?;
    let len = file.metadata().map_err(err)?.len();
    *budget = budget
        .checked_sub(len)
        .ok_or("Texture markup package exceeds 100 MiB.")?;
    if len == 0 {
        return Err("A texture markup output is empty.".into());
    }
    let mut bytes = Vec::new();
    file.take(len + 1).read_to_end(&mut bytes).map_err(err)?;
    if bytes.len() as u64 != len {
        return Err("A texture markup output changed size during read-back.".into());
    }
    Ok((
        Attachment {
            path: name.into(),
            bytes: len,
            sha256: digest(&bytes),
        },
        bytes,
    ))
}

fn write_output(
    root: &Path,
    name: &str,
    write: impl FnOnce(&mut BufWriter<File>) -> R<()>,
) -> R<()> {
    let f = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(name))
        .map_err(err)?;
    let mut f = BufWriter::new(f);
    write(&mut f)?;
    f.flush().map_err(err)?;
    f.get_ref().sync_all().map_err(err)
}

fn read_png(bytes: &[u8], size: (u32, u32)) -> R<image::DynamicImage> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(size.0);
    limits.max_image_height = Some(size.1);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoded = reader.decode().map_err(err)?;
    if (decoded.width(), decoded.height()) != size {
        return Err("Texture markup PNG read-back dimensions changed.".into());
    }
    Ok(decoded)
}

fn tint(src: [u8; 4]) -> [u8; 4] {
    [
        ((u16::from(src[0]) * 32 + 255 * 68 + 50) / 100) as u8,
        ((u16::from(src[1]) * 32 + 50) / 100) as u8,
        ((u16::from(src[2]) * 32 + 50) / 100) as u8,
        src[3],
    ]
}

fn render<'a>(
    stage: &Path,
    ordinal: usize,
    open: &Opened,
    map: &'a ManagedMap,
    strokes: &'a [Stroke],
    output_budget: &mut u64,
    raster_budget: &mut u64,
) -> R<Option<Target<'a>>> {
    let req = &map.request;
    let size = (req.width, req.height);
    let mut mask = workbench_brush::original_mask(size, strokes, raster_budget)?;
    let selected = mask.iter().filter(|&&m| m == 1).count();
    if selected == 0 {
        return Ok(None);
    }
    mask.iter_mut().for_each(|p| *p *= 255);
    let (w, h) = size;
    map.with_export_pixels(open, |bytes, format, source| {
        let ext = if format == ImageFormat::Png {
            "png"
        } else {
            "jpg"
        };
        let original_name = format!("map-{ordinal:02}-original.{ext}");
        let marked_name = format!("map-{ordinal:02}-marked.png");
        let mask_name = format!("map-{ordinal:02}-mask.png");
        write_output(stage, &original_name, |f| f.write_all(bytes).map_err(err))?;
        let (original, original_bytes) = readback(stage, &original_name, output_budget)?;
        if original_bytes != bytes || original.sha256 != req.payload_sha256 {
            return Err("Exported original does not match the pinned embedded image.".into());
        }
        drop(original_bytes);

        let marked = RgbaImage::from_fn(w, h, |x, y| {
            let src = source.get_pixel(x, y).0;
            image::Rgba(if mask[(y * w + x) as usize] == 255 {
                tint(src)
            } else {
                src
            })
        });
        let encode = |name: &str, raw: &[u8], format| {
            write_output(stage, name, |f| {
                image::codecs::png::PngEncoder::new(f)
                    .write_image(raw, w, h, format)
                    .map_err(err)
            })
        };
        encode(&marked_name, marked.as_raw(), ExtendedColorType::Rgba8)?;
        drop(marked);
        encode(&mask_name, &mask, ExtendedColorType::L8)?;

        let (mask_file, mask_bytes) = readback(stage, &mask_name, output_budget)?;
        let loaded = read_png(&mask_bytes, size)?;
        if loaded.as_luma8().is_none_or(|out| out.as_raw() != &mask) {
            return Err("PNG read-back did not reproduce the full-size binary mask.".into());
        }
        drop((loaded, mask_bytes));
        let (marked_file, marked_bytes) = readback(stage, &marked_name, output_budget)?;
        let loaded = read_png(&marked_bytes, size)?.into_rgba8();
        for ((saved, original), m) in loaded.pixels().zip(source.pixels()).zip(mask) {
            let expected = if m == 255 {
                tint(original.0)
            } else {
                original.0
            };
            if saved.0 != expected {
                return Err(
                    "Marked PNG changed pixels outside the matte or failed tint verification."
                        .into(),
                );
            }
        }
        Ok(Some(Target {
            material_index: map.material_index,
            material: &req.material,
            channel: req.channel,
            image_index: map.image_index,
            image: &req.image,
            tex_coord: map.tex_coord,
            color_space: &req.color_space,
            width: w,
            height: h,
            selected_pixels: selected,
            strokes,
            original,
            marked: marked_file,
            mask: mask_file,
        }))
    })
}

pub fn export(open: &Opened, book: &Book, map: &ManagedMap, all: bool, dest: &Path) -> R<Package> {
    prepare(open, book, map, all, dest, || Ok(()))
}

fn prepare(
    open: &Opened,
    book: &Book,
    map: &ManagedMap,
    all: bool,
    dest: &Path,
    before_publish: impl FnOnce() -> R<()>,
) -> R<Package> {
    let destination = projects::directory(dest)?;
    if projects::reserved_storage(&destination) || destination.starts_with(&open.request.root) {
        return Err("Choose a destination outside projects and backups.".into());
    }
    let rows = book.export_targets(open, map, all)?;
    if rows.is_empty() {
        return Err("No saved texture strokes for this selection.".into());
    }
    let mut total = 0;
    for (map, _) in &rows {
        let size = u64::from(map.request.width) * u64::from(map.request.height);
        total += size;
        if size > MAX_MAP_PIXELS || total > MAX_BATCH_PIXELS || rows.len() > MAX_MAPS {
            return Err(
                "Export supports up to 16 maps, 16 Mi pixels per map and 32 Mi pixels per package."
                    .into(),
            );
        }
    }

    let stage = tempfile::Builder::new()
        .prefix(".Asset-Texture-Markup-")
        .tempdir_in(&destination)
        .map_err(err)?;
    let mut targets = Vec::new();
    let mut output_budget = MAX_OUTPUT;
    let mut raster_budget = 128_000_000;
    let mut empty = 0;
    for (i, (map, strokes)) in rows.into_iter().enumerate() {
        if let Some(target) = render(
            stage.path(),
            i + 1,
            open,
            map,
            strokes,
            &mut output_budget,
            &mut raster_budget,
        )? {
            targets.push(target);
        } else {
            empty += 1;
        }
    }
    if targets.is_empty() {
        return Err("Texture mask is empty. Paint an area before exporting.".into());
    }
    let stamp = match open.request.slot {
        Slot::Current => "current",
        Slot::Candidate => "candidate",
        Slot::Previous => return Err("Open a live Current or Candidate asset.".into()),
    };
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "schemaVersion": 1,
        "type": "aetherflow-asset-texture-markup",
        "projectId": open.project_id(),
        "assetId": open.request.asset,
        "assetName": open.title,
        "glbSha256": open.request.digest,
        "slotAtExport": stamp,
        "scope": if all { "revision" } else { "selected-map" },
        "coordinates": "Zero-based top-left original texels. White mask selects pixels; black protects them. Material, image and TEXCOORD indices are zero-based glTF indices.",
        "markedPreview": "8-bit decoded RGBA; red overlay only where the binary mask is white. This is not a repaired texture.",
        "skippedEmptyMaps": empty,
        "targets": &targets
    })).map_err(err)?;
    write_output(stage.path(), "manifest.json", |f| {
        f.write_all(&bytes).map_err(err)
    })?;
    let (_, read) = readback(stage.path(), "manifest.json", &mut output_budget)?;
    if read != bytes {
        return Err("Texture markup manifest changed during verification.".into());
    }

    before_publish()?;
    book.with_export_guard(open, || {
        if projects::directory(&destination)? != destination
            || projects::reserved_storage(&destination)
        {
            return Err("The texture markup destination changed before publication.".into());
        }
        let folder = asset_layout::publish_package(stage, &destination)?;
        Ok(Package {
            folder,
            count: targets.len(),
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        assets_catalog::{Catalog, Kind},
        workbench::managed_maps,
        workbench_asset::Request,
        workbench_brush::{Mode, Pixel},
    };
    use serde_json::{Value, json};
    use std::fs;

    #[test]
    fn texture_markup_tint_preserves_alpha_even_at_opaque_red_limit() {
        assert_eq!(tint([255, 255, 255, 7]), [255, 82, 82, 7]);
        assert_eq!(tint([0, 0, 0, 0]), [173, 0, 0, 0]);
    }

    fn with_exact_jpeg(raw: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let map = image::RgbImage::from_fn(1286, 733, |x, y| {
            image::Rgb([(x % 97 * 2) as u8, (y % 83 * 3) as u8, 113])
        });
        let mut jpg = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(map)
            .write_to(&mut jpg, ImageFormat::Jpeg)
            .unwrap();
        let jpg = jpg.into_inner();
        let mut model = gltf::binary::Glb::from_slice(raw).unwrap();
        let mut doc: Value = serde_json::from_slice(&model.json).unwrap();
        let texture = doc["materials"][0]["pbrMetallicRoughness"]["baseColorTexture"]["index"]
            .as_u64()
            .unwrap() as usize;
        let image = doc["textures"][texture]["source"].as_u64().unwrap() as usize;
        let mut bin = model.bin.take().unwrap().into_owned();
        bin.resize(bin.len().next_multiple_of(4), 0);
        let offset = bin.len();
        bin.extend_from_slice(&jpg);
        let views = doc["bufferViews"].as_array_mut().unwrap();
        let view = views.len();
        views.push(json!({"buffer":0, "byteOffset":offset, "byteLength":jpg.len()}));
        doc["images"][image]["bufferView"] = view.into();
        doc["images"][image]["mimeType"] = "image/jpeg".into();
        doc["buffers"][0]["byteLength"] = bin.len().into();
        model.json = serde_json::to_vec(&doc).unwrap().into();
        model.bin = Some(bin.into());
        (model.to_vec().unwrap(), jpg)
    }

    #[test]
    #[ignore = "requires a textured lantern GLB"]
    fn real_managed_texture_delivery_roundtrips_exact_png_jpeg_pixels_and_rolls_back() {
        let source = fs::read(std::env::var_os("AETHERFLOW_QA_ASSET_MAP_GLB").unwrap()).unwrap();
        let (candidate, jpeg) = with_exact_jpeg(&source);
        let temp = tempfile::tempdir().unwrap();
        let lib = projects::Library::at(temp.path().join("app"));
        let project = lib.create("Texture markup export").unwrap();
        let root = &project.root;
        let (catalog, original) = Catalog::default()
            .add(root, "Original.glb", Kind::Prop, &source)
            .unwrap();
        let card = &catalog.entries[0];
        let folder = card.path(root);
        let (review, _) = original
            .stage(&folder, "JPEG Candidate.glb", &candidate)
            .unwrap();
        let pinned = review.candidate.as_ref().unwrap();
        let req = Request {
            root: root.clone(),
            asset: card.id.clone(),
            slot: Slot::Candidate,
            digest: pinned.id().into(),
        };
        let open = req.clone().open().unwrap().0;
        let current = Request {
            slot: Slot::Current,
            digest: original.current.as_ref().unwrap().id().into(),
            ..req.clone()
        }
        .open()
        .unwrap()
        .0;
        let maps = managed_maps(&open).unwrap();
        let base = maps
            .iter()
            .find(|m| m.request.payload_sha256 == digest(&jpeg))
            .unwrap();
        let normal = maps
            .iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        let work = |mode, points| Stroke {
            mode,
            radius: 1,
            points,
        };
        let draw = work(
            Mode::Paint,
            vec![Pixel { x: 0, y: 2 }, Pixel { x: 3, y: 2 }],
        );
        let erase = work(Mode::Erase, vec![Pixel { x: 0, y: 2 }]);
        let drawn = work(
            Mode::Paint,
            vec![Pixel { x: 17, y: 22 }, Pixel { x: 32, y: 25 }],
        );
        let preview = base.preview(&open).unwrap();
        assert!(preview.downsampled);
        let shown = preview.pixels.dimensions();
        assert_ne!(shown, (1286, 733));
        let init = Book::load(&open).unwrap();
        let dest = temp.path().join("delivery");
        fs::create_dir(&dest).unwrap();
        let count = || fs::read_dir(&dest).unwrap().count();
        assert!(export(&open, &init, normal, false, &dest).is_err());
        assert_eq!(count(), 0);
        let book = init
            .write_stroke(&open, normal, draw.clone(), (4, 4))
            .unwrap()
            .0
            .write_stroke(&open, normal, erase.clone(), (4, 4))
            .unwrap()
            .0
            .write_stroke(&open, base, drawn.clone(), shown)
            .unwrap()
            .0;
        let other_map = managed_maps(&current)
            .unwrap()
            .into_iter()
            .find(|m| m.request.channel == MapRole::Normal)
            .unwrap();
        assert!(export(&current, &book, &other_map, true, &dest).is_err());
        assert!(export(&open, &book, normal, false, root).is_err());
        let index = root.join(crate::workbench_asset_notes::INDEX);
        let initial_index = fs::read(&index).unwrap();
        let initial_review = fs::read(folder.join("review.json")).unwrap();
        let manifest = |pkg: &Package| -> Value {
            serde_json::from_slice(&fs::read(pkg.folder.join("manifest.json")).unwrap()).unwrap()
        };
        let single = export(&open, &book, normal, false, &dest).unwrap();
        assert_eq!(single.count, 1);
        assert_eq!(manifest(&single)["scope"], "selected-map");
        let all = export(&open, &book, normal, true, &dest).unwrap();
        assert_eq!(all.count, 2);
        let doc = manifest(&all);
        assert_eq!(doc["glbSha256"], pinned.id());
        assert_eq!(doc["projectId"], project.info.id);
        assert_eq!(doc["slotAtExport"], "candidate");
        for t in doc["targets"].as_array().unwrap() {
            let load = |name| {
                let row = &t[name];
                let data = fs::read(all.folder.join(row["path"].as_str().unwrap())).unwrap();
                assert_eq!(row["bytes"], data.len());
                assert_eq!(row["sha256"], digest(&data));
                data
            };
            let original = load("original");
            let marked = image::load_from_memory(&load("marked"))
                .unwrap()
                .into_rgba8();
            let mask = image::load_from_memory(&load("mask")).unwrap().into_luma8();
            let source = image::load_from_memory(&original).unwrap().into_rgba8();
            assert_eq!(marked.dimensions(), source.dimensions());
            assert_eq!(mask.dimensions(), source.dimensions());
            if t["channel"] == "base-color" {
                assert_eq!(original, jpeg);
                assert_eq!(mask.dimensions(), (1286, 733));
                assert!(t["original"]["path"].as_str().unwrap().ends_with(".jpg"));
                assert_eq!(mask.get_pixel(17, 22).0[0], 255);
            } else {
                assert_eq!(digest(&original), normal.request.payload_sha256);
                assert_eq!(mask.dimensions(), (4, 4));
                assert_eq!(mask.get_pixel(0, 2).0[0], 0);
                assert_eq!(mask.get_pixel(3, 2).0[0], 255);
            }
            assert!(mask.as_raw().iter().all(|p| *p == 0 || *p == 255));
            assert_eq!(
                t["selectedPixels"],
                mask.as_raw().iter().filter(|&&p| p == 255).count()
            );
            for ((before, after), matte) in source.pixels().zip(marked.pixels()).zip(mask.pixels())
            {
                assert_eq!(after.0[3], before.0[3]);
                if matte.0[0] == 0 {
                    assert_eq!(before, after);
                } else {
                    assert_ne!(before, after);
                }
            }
        }
        assert_eq!(fs::read(&index).unwrap(), initial_index);
        assert_eq!(
            fs::read(folder.join("review.json")).unwrap(),
            initial_review
        );
        assert_eq!(fs::read(pinned.path(&folder)).unwrap(), candidate);

        // A bad second map never publishes the first map as a partial package.
        let mut broken: Value = serde_json::from_slice(&initial_index).unwrap();
        let wrong = broken["drafts"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|d| d["key"]["map"]["request"]["channel"] == "normal")
            .unwrap();
        wrong["key"]["map"]["request"]["payloadSha256"] = "f".repeat(64).into();
        fs::write(&index, serde_json::to_vec(&broken).unwrap()).unwrap();
        let broken = Book::load(&open).unwrap();
        assert!(export(&open, &broken, base, true, &dest).is_err());
        assert_eq!(count(), 2);
        fs::write(&index, &initial_index).unwrap();
        let changed = prepare(&open, &book, normal, true, &dest, || {
            book.write_stroke(&open, normal, draw.clone(), (4, 4))?;
            Ok(())
        });
        assert!(changed.unwrap_err().contains("changed during export"));
        assert_eq!(count(), 2);
        fs::write(&index, &initial_index).unwrap();

        let stale = prepare(&open, &book, normal, true, &dest, || {
            review.accept(&folder)?;
            Ok(())
        });
        assert!(stale.is_err());
        assert_eq!(count(), 2);
        let accepted = Request {
            slot: Slot::Current,
            ..req
        }
        .open()
        .unwrap()
        .0;
        let book = Book::load(&accepted).unwrap();
        let mut damaged = candidate.clone();
        damaged[25] ^= 1;
        fs::write(pinned.path(&folder), damaged).unwrap();
        assert!(export(&accepted, &book, normal, true, &dest).is_err());
        assert_eq!(count(), 2);
        fs::write(pinned.path(&folder), &candidate).unwrap();

        let open = Request {
            root: root.clone(),
            asset: card.id.clone(),
            slot: Slot::Current,
            digest: pinned.id().into(),
        }
        .open()
        .unwrap()
        .0;
        let book = Book::load(&open).unwrap();
        let blanker = Stroke {
            mode: Mode::Erase,
            radius: 16,
            points: vec![Pixel { x: 1, y: 1 }],
        };
        let cleared = book.write_stroke(&open, normal, blanker, (4, 4)).unwrap().0;
        assert!(
            export(&open, &cleared, normal, false, &dest)
                .unwrap_err()
                .contains("empty")
        );
        assert_eq!(count(), 2);
    }
}
