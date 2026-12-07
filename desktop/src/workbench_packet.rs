//! Portable, local-only report for explicitly selected Workbench notes.
use crate::{
    asset_layout::publish_package,
    characters::valid_digest,
    glb::Scene,
    projects,
    raster::{self, Look, View},
    workbench::geometry_digest,
    workbench_marks::{self, Book, Mark, Target},
};
use image::{ImageFormat, Rgba, RgbaImage};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    fs::OpenOptions,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};

type R<T> = Result<T, String>;
const WIDTH: u32 = 840;
const HEIGHT: u32 = 960;
const MAX_PNG: usize = 6 * 1024 * 1024;
const MAX_MARKS: usize = 16;
const PIN: [u8; 4] = [86, 214, 242, 255];
const VIEWS: [(&str, &str, f32); 3] = [
    ("front.png", "Front", 0.),
    ("side.png", "Right side", std::f32::consts::FRAC_PI_2),
    ("back.png", "Back", std::f32::consts::PI),
];

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub name: String,
    pub format: String,
    pub target: Target,
    pub preview_sha256: String,
    pub clip: Option<String>,
    pub driver_lists_disabled: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Placement {
    number: usize,
    surface_pixel: [i32; 2],
    label_pixel: [i32; 2],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Picture {
    file: &'static str,
    view: &'static str,
    yaw_radians: f32,
    width: u32,
    height: u32,
    sha256: String,
    visible_marks: Vec<Placement>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn write_checked(directory: &Path, file: &str, bytes: &[u8]) -> R<String> {
    let path = directory.join(file);
    let mut dst = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&path)
        .map_err(err)?;
    dst.write_all(bytes)
        .and_then(|_| dst.sync_all())
        .map_err(err)?;
    drop(dst);
    let (src, len) = projects::checked_file(directory, Path::new(file))?;
    let (_, got) = projects::stream(src, std::io::sink(), len)?;
    if len != bytes.len() as u64 || got != sha(bytes) {
        return Err("Review package file did not reopen with the expected checksum.".into());
    }
    Ok(got)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn label(shape: &str) -> bool {
    !shape.is_empty() && shape.chars().count() <= 180 && !shape.chars().any(char::is_control)
}

fn html(source: &Source, marks: &[Mark], pictures: &[Picture]) -> String {
    use std::fmt::Write as _;
    let mut page = String::new();
    let pose = match (&source.clip, source.target.frame) {
        (Some(c), Some((_, n))) => format!("{} · Frame {n}", escape(c)),
        _ => "Rest pose".into(),
    };
    let _ = write!(
        page,
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src 'self' file:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><title>AetherFlow Workbench Review</title>
<style>body{{color:#eee;background:#111;font:16px/1.5 system-ui,sans-serif;max-width:1200px;margin:2rem auto;padding:0 1rem}}h1{{line-height:1.15}}code{{overflow-wrap:anywhere}}section{{display:grid;grid-template-columns:repeat(auto-fit,minmax(min(100%,260px),1fr));gap:1rem}}figure{{margin:0}}img{{display:block;width:100%;height:auto;border-radius:4px}}figcaption,small{{color:#bbb}}li{{margin:.4rem 0}}a{{color:#56d6f2}}</style>
<h1>{}</h1><p>{pose} · {} saved {}</p><p><strong>Source SHA-256:</strong> <code>{}</code></p>"#,
        escape(&source.name),
        marks.len(),
        if marks.len() == 1 { "mark" } else { "marks" },
        source.target.source
    );
    if source.driver_lists_disabled > 0 {
        page.push_str("<p>Blender drivers are disabled in this preview; driver-based correctives are not evaluated.</p>");
    }
    page.push_str("<section>");
    for picture in pictures {
        let visible = if picture.visible_marks.is_empty() {
            "none".into()
        } else {
            picture
                .visible_marks
                .iter()
                .map(|p| p.number.to_string())
                .collect::<Vec<_>>()
                .join(", ")
        };
        let _ = write!(
            page,
            "<figure><a href=\"{}\"><img src=\"{}\" width=\"{}\" height=\"{}\" alt=\"{}\"></a><figcaption>{} · visible marks: {visible}</figcaption></figure>",
            picture.file, picture.file, picture.width, picture.height, picture.view, picture.view
        );
    }
    page.push_str("</section><h2>Defect notes</h2><ol>");
    for m in marks {
        let _ = write!(page, "<li>{}</li>", escape(&m.text));
    }
    page.push_str("</ol><p><small>Portable review only. The original model is not included. <a href=\"review.json\">Manifest and image checksums</a></small></p></html>");
    page
}

fn dot(image: &mut RgbaImage, point: [i32; 2], color: [u8; 4]) {
    if point[0] >= 0
        && point[1] >= 0
        && point[0] < image.width() as i32
        && point[1] < image.height() as i32
    {
        image.put_pixel(point[0] as u32, point[1] as u32, Rgba(color));
    }
}

fn badge(image: &mut RgbaImage, anchor: [i32; 2], center: [i32; 2], number: usize) {
    let [x, y] = center;
    let [a, b] = anchor;
    let steps = ((x - a).abs().max((y - b).abs())).max(1);
    for i in 0..=steps {
        let tip = [a + (x - a) * i / steps, b + (y - b) * i / steps];
        dot(image, tip, PIN);
        dot(image, [tip[0] + 1, tip[1]], PIN);
    }
    for j in -2..=2 {
        for i in -2..=2 {
            dot(image, [a + i, b + j], PIN);
        }
    }
    for j in -12..=12 {
        for i in -13..=13 {
            dot(
                image,
                [x + i, y + j],
                if i.abs() > 11 || j.abs() > 10 {
                    PIN
                } else {
                    [14, 19, 21, 255]
                },
            );
        }
    }
    const DIGITS: [[u8; 5]; 10] = [
        [7, 5, 5, 5, 7],
        [2, 6, 2, 2, 7],
        [7, 1, 7, 4, 7],
        [7, 1, 7, 1, 7],
        [5, 5, 7, 1, 1],
        [7, 4, 7, 1, 7],
        [7, 4, 7, 5, 7],
        [7, 1, 2, 2, 2],
        [7, 5, 7, 5, 7],
        [7, 5, 7, 1, 7],
    ];
    let n = number.to_string();
    let left = x - if n.len() == 1 { 3 } else { 7 };
    for (column, ch) in n.bytes().enumerate() {
        for (row, bits) in DIGITS[(ch - b'0') as usize].iter().enumerate() {
            for i in 0..3 {
                if bits & (1 << (2 - i)) != 0 {
                    for dy in 0..2 {
                        for dx in 0..2 {
                            dot(
                                image,
                                [
                                    left + 8 * column as i32 + 2 * i + dx,
                                    y - 5 + 2 * row as i32 + dy,
                                ],
                                [250, 250, 250, 255],
                            );
                        }
                    }
                }
            }
        }
    }
}

fn picture(scene: &Scene, marks: &[Mark], yaw: f32) -> (RgbaImage, Vec<Placement>) {
    let view = View {
        yaw,
        pitch: 0.,
        zoom: 1.,
        pan: glam::Vec2::ZERO,
        look: Look::Material,
        frame: None,
    };
    let mut img = raster::render(scene, view, WIDTH, HEIGHT);
    // The native GPU frame uses BGRA; PNG expects RGBA.
    for p in img.pixels_mut() {
        p.0.swap(0, 2);
    }
    let mut locations: Vec<Placement> = vec![];
    for (ordinal, m) in marks.iter().enumerate() {
        let Some(p) = raster::pin_pixel(scene, view, WIDTH, HEIGHT, m.anchor) else {
            continue;
        };
        let a = [p.x.round() as i32, p.y.round() as i32];
        let mut center = None;
        for radius in (25..=190).step_by(18) {
            for [dx, dy] in [
                [1, -1],
                [-1, -1],
                [1, 1],
                [-1, 1],
                [0, -1],
                [0, 1],
                [1, 0],
                [-1, 0],
            ] {
                let b = [a[0] + radius * dx, a[1] + radius * dy];
                if b[0] < 15 || b[1] < 15 || b[0] >= WIDTH as i32 - 15 || b[1] >= HEIGHT as i32 - 15
                {
                    continue;
                }
                if locations.iter().all(|l| {
                    (l.label_pixel[0] - b[0]).abs() > 28 || (l.label_pixel[1] - b[1]).abs() > 26
                }) {
                    center = Some(b);
                    break;
                }
            }
            if center.is_some() {
                break;
            }
        }
        let b = center.unwrap_or([
            a[0].clamp(15, WIDTH as i32 - 16),
            a[1].clamp(15, HEIGHT as i32 - 16),
        ]);
        locations.push(Placement {
            number: ordinal + 1,
            surface_pixel: a,
            label_pixel: b,
        });
    }
    // Draw badges last, so leader lines never cover another badge's number.
    for mark in &locations {
        badge(&mut img, mark.surface_pixel, mark.label_pixel, mark.number);
    }
    for mark in &locations {
        badge(&mut img, mark.label_pixel, mark.label_pixel, mark.number);
    }
    (img, locations)
}

pub fn export(
    root: &Path,
    to: &Path,
    source: Source,
    scene: &Scene,
    marks: Vec<Mark>,
) -> R<PathBuf> {
    let to = projects::directory(to)?;
    if to.starts_with(projects::directory(root)?) || projects::reserved_storage(&to) {
        return Err("Choose a folder outside the source project and its backups.".into());
    }
    if marks.is_empty()
        || marks.len() > MAX_MARKS
        || !label(&source.name)
        || !valid_digest(&source.target.source)
        || !matches!(source.format.as_str(), "blend" | "fbx" | "obj")
        || source.clip.as_deref().is_some_and(|s| !label(s))
        || source.clip.is_some() != source.target.frame.is_some()
        || source.preview_sha256 != sha(&scene.bytes)
        || source.target.geometry != geometry_digest(scene)
        || marks
            .iter()
            .any(|m| m.target != source.target || m.anchor.resolve(scene).is_none())
    {
        return Err("The notes do not match the exact displayed source and pose.".into());
    }
    let check = || -> R<()> {
        if Book::load(root)?.matching(&source.target).ne(marks.iter()) {
            return Err(
                "These Workbench notes changed. Reopen the source before exporting.".into(),
            );
        }
        Ok(())
    };
    check()?;
    let staged = tempfile::Builder::new()
        .prefix(".Workbench-Review-")
        .tempdir_in(&to)
        .map_err(err)?;
    let mut pictures = Vec::new();
    for (file, title, yaw) in VIEWS {
        let (image, visible_marks) = picture(scene, &marks, yaw);
        let mut bytes = Cursor::new(Vec::new());
        image.write_to(&mut bytes, ImageFormat::Png).map_err(err)?;
        let bytes = bytes.into_inner();
        if bytes.len() > MAX_PNG {
            return Err("Review image exceeds its size limit.".into());
        }
        let h = write_checked(staged.path(), file, &bytes)?;
        let decoded = image::open(staged.path().join(file))
            .map_err(err)?
            .to_rgba8();
        if decoded != image {
            return Err("Review PNG did not reopen with identical pixels.".into());
        }
        pictures.push(Picture {
            file,
            view: title,
            yaw_radians: yaw,
            width: WIDTH,
            height: HEIGHT,
            sha256: h,
            visible_marks,
        });
    }
    let html = html(&source, &marks, &pictures);
    let html_hash = write_checked(staged.path(), "review.html", html.as_bytes())?;
    let notes: Vec<_> = marks
        .iter()
        .enumerate()
        .map(|(i, m)| serde_json::json!({"number":i+1,"id":m.id,"note":m.text,"anchor":m.anchor}))
        .collect();
    let manifest = serde_json::to_vec_pretty(&serde_json::json!({
        "format":1, "kind":"aetherflow-workbench-review", "source":source,
        "reviewHtml":{"file":"review.html","sha256":html_hash},
        "notes":notes,"views":pictures,
    }))
    .map_err(err)?;
    write_checked(staged.path(), "review.json", &manifest)?;
    let _lock = projects::lease(root, workbench_marks::LOCK)?;
    check()?;
    if projects::directory(&to)? != to {
        return Err("Destination changed before publishing the review.".into());
    }
    publish_package(staged, &to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glb::{Alpha, Material, Primitive, Vertex};
    use glam::{Vec2, Vec3, Vec4};
    use std::fs;

    fn test_scene() -> Scene {
        let part = |z| Primitive {
            verts: [
                Vec3::new(-1., -1., z),
                Vec3::new(1., -1., z),
                Vec3::new(0., 1., z),
            ]
            .into_iter()
            .map(|pos| Vertex {
                pos,
                normal: Vec3::Z,
                tangent: Vec4::X,
                uv: Vec2::ZERO,
                color: Vec4::ONE,
            })
            .collect(),
            tris: vec![[0, 1, 2]],
            mat: 0,
        };
        Scene {
            name: "Exact packet test".into(),
            parts: vec![part(1.), part(0.)],
            materials: vec![Material {
                base: Vec4::new(0.65, 0.12, 0.08, 1.),
                albedo: None,
                normal: None,
                mr: None,
                occlusion: None,
                emissive: None,
                emission: Vec3::ZERO,
                metallic: 0.,
                roughness: 0.6,
                alpha: Alpha::Opaque,
                cutoff: 0.5,
                two_sided: true,
            }],
            images: vec![],
            image_keys: vec![],
            nodes: vec!["front".into(), "rear".into()],
            triangles: 2,
            bones: 0,
            min: Vec3::splat(-1.),
            max: Vec3::ONE,
            bytes: Default::default(),
        }
    }

    #[test]
    fn report_has_exact_matching_notes_checked_images_and_escaped_caption() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let target_folder = temp.path().join("out");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&target_folder).unwrap();
        let scene = test_scene();
        let anchor = raster::pick(
            &scene,
            View {
                yaw: 0.,
                pitch: 0.,
                zoom: 1.,
                pan: Vec2::ZERO,
                look: Look::Material,
                frame: None,
            },
            WIDTH,
            HEIGHT,
            Vec2::new(420., 480.),
        )
        .unwrap();
        let target = Target {
            source: "a".repeat(64),
            geometry: geometry_digest(&scene),
            frame: Some((3, 45)),
        };
        let source = || Source {
            name: "Model <b>".into(),
            format: "blend".into(),
            target: target.clone(),
            preview_sha256: sha(&scene.bytes),
            clip: Some("Stress & test".into()),
            driver_lists_disabled: 1,
        };
        let marks = Book::load(&project)
            .unwrap()
            .add(
                &project,
                target.clone(),
                anchor,
                "Check <script>alert('x')</script> seam & shading",
            )
            .unwrap()
            .add(
                &project,
                Target {
                    frame: None,
                    ..target.clone()
                },
                anchor,
                "Unrelated rest mark",
            )
            .unwrap();
        let selected: Vec<_> = marks.matching(&target).cloned().collect();
        let out = export(&project, &target_folder, source(), &scene, selected.clone()).unwrap();
        let mut files: Vec<_> = fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        files.sort();
        assert_eq!(
            files,
            [
                "back.png",
                "front.png",
                "review.html",
                "review.json",
                "side.png"
            ]
        );
        let html = fs::read_to_string(out.join("review.html")).unwrap();
        assert!(html.contains("Check &lt;script&gt;"));
        assert!(!html.contains("<script>") && !html.contains("Unrelated rest mark"));
        assert!(html.contains("Frame 45"));
        let m: serde_json::Value =
            serde_json::from_slice(&fs::read(out.join("review.json")).unwrap()).unwrap();
        assert_eq!(m["source"]["target"]["frame"], serde_json::json!([3, 45]));
        assert_eq!(m["notes"].as_array().unwrap().len(), 1);
        assert_eq!(m["views"][0]["visibleMarks"][0]["number"], 1);
        assert!(m["views"][1]["visibleMarks"].as_array().unwrap().is_empty());
        assert!(m["views"][2]["visibleMarks"].as_array().unwrap().is_empty());
        for v in m["views"].as_array().unwrap() {
            let path = out.join(v["file"].as_str().unwrap());
            assert_eq!(sha(&fs::read(&path).unwrap()), v["sha256"]);
            assert_eq!(image::open(path).unwrap().width(), WIDTH);
        }
        let count = fs::read_dir(&target_folder).unwrap().count();
        assert!(export(&project, &project, source(), &scene, selected.clone()).is_err());
        marks.remove(&project, &target, selected[0].id).unwrap();
        assert!(export(&project, &target_folder, source(), &scene, selected).is_err());
        assert_eq!(fs::read_dir(&target_folder).unwrap().count(), count);
    }
}
