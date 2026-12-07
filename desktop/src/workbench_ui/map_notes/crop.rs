use super::*;

struct CropKey {
    id: u64,
    point: ImagePoint,
    text: String,
}

struct CropFrames {
    bounds: workbench::CropBounds,
    images: [Arc<RenderImage>; 3],
}

pub(super) struct CropView {
    key: Arc<CropKey>,
    result: Option<Result<CropFrames, String>>,
    scale: u8,
}

impl MapNotes {
    pub(in crate::workbench_ui) fn take_crop_images(&mut self) -> Option<[Arc<RenderImage>; 3]> {
        self.crop
            .take()
            .and_then(|view| view.result)
            .and_then(Result::ok)
            .map(|p| p.images)
    }
}

/// Align both bounds to the surface's physical-pixel grid. No interpolation
/// happens between source texels; scale >1 uses exact copies made on the CPU.
fn physical_rect(
    bounds: Bounds<gpui::Pixels>,
    dpr: f32,
    w: u32,
    h: u32,
) -> Option<Bounds<gpui::Pixels>> {
    if !dpr.is_finite() || dpr <= 0. {
        return None;
    }
    let left = (f32::from(bounds.origin.x) * dpr).ceil();
    let top = (f32::from(bounds.origin.y) * dpr).ceil();
    let right = (f32::from(bounds.origin.x + bounds.size.width) * dpr).floor();
    let bottom = (f32::from(bounds.origin.y + bounds.size.height) * dpr).floor();
    let dx = right - left - w as f32;
    let dy = bottom - top - h as f32;
    if dx < 0. || dy < 0. {
        return None;
    }
    // GPUI floors origin and ceils size after multiplying by DPR. Bias
    // representational rounding inward to the intended integer in that path.
    let origin = |p: f32| {
        let v = p / dpr;
        px(if v * dpr < p { v.next_up() } else { v })
    };
    let extent = |p: f32| {
        let v = p / dpr;
        px(if v * dpr > p { v.next_down() } else { v })
    };
    Some(Bounds::new(
        point(
            origin(left + (dx / 2.).floor()),
            origin(top + (dy / 2.).floor()),
        ),
        size(extent(w as f32), extent(h as f32)),
    ))
}

fn expand_rgba(pixels: &image::RgbaImage, scale: u32) -> image::RgbaImage {
    image::RgbaImage::from_fn(pixels.width() * scale, pixels.height() * scale, |x, y| {
        let p = pixels.get_pixel(x / scale, y / scale).0;
        image::Rgba([p[2], p[1], p[0], p[3]]) // GPUI takes BGRA.
    })
}

fn crop_frames(bounds: workbench::CropBounds, pixels: &image::RgbaImage) -> CropFrames {
    let images = [1, 2, 3].map(|scale| {
        Arc::new(RenderImage::new([image::Frame::new(expand_rgba(
            pixels, scale,
        ))]))
    });
    CropFrames { bounds, images }
}

impl Studio {
    fn active_crop_view(&mut self) -> Option<&mut MapView> {
        if let Some(v) = self.workbench_ui.map_view.as_ref()
            && v.selection.managed.is_some()
        {
            if self.page != Page::Workbench
                || self.import_busy
                || self.chat.busy()
                || self.workbench_ui.details != Details::Materials
                || !matches!(v.result, Some(Ok(_)))
                || !self.map_source_matches(&v.selection)
            {
                return None;
            }
            return self.workbench_ui.map_view.as_mut();
        }
        self.active_map_notes()
    }

    pub(in crate::workbench_ui::map_notes) fn pick_managed_pixel(
        &mut self,
        selected: &Arc<MapSelection>,
        click: &MouseDownEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(view) = self.active_crop_view() else {
            return;
        };
        if !Arc::ptr_eq(selected, &view.selection) {
            return;
        }
        let Some(point) = view
            .notes
            .fitted
            .get()
            .and_then(|fit| fit.pick(click.position.x.into(), click.position.y.into()))
        else {
            return;
        };
        self.close_map_crop();
        if let Some(view) = self.active_crop_view() {
            view.notes.fitted.set(None);
            view.notes.crop = Some(CropView {
                key: Arc::new(CropKey {
                    id: 0,
                    point,
                    text: "Read-only pixel inspection".into(),
                }),
                result: None,
                scale: 2,
            });
        }
        self.start_workbench_map(cx);
        cx.notify();
    }

    pub(super) fn open_map_crop(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let Some(note) = view.notes.book.as_ref().and_then(|b| {
            b.matching(&view.selection.request)
                .find(|n| Some(n.id) == view.notes.focused)
        }) else {
            return;
        };
        if view.notes.writing || view.notes.armed {
            return;
        }
        let key = Arc::new(CropKey {
            id: note.id,
            point: note.point,
            text: note.text.clone(),
        });
        self.close_map_crop();
        if let Some(view) = self.active_map_notes() {
            view.notes.fitted.set(None);
            view.notes.crop = Some(CropView {
                key,
                result: None,
                scale: 2,
            });
        }
        self.start_workbench_map(cx);
        cx.notify();
    }

    pub(super) fn close_map_crop(&mut self) {
        let ui = &mut self.workbench_ui;
        if let Some(images) = ui
            .map_view
            .as_mut()
            .and_then(|view| view.notes.take_crop_images())
        {
            ui.retired_map_images.extend(images);
        }
    }

    pub(in crate::workbench_ui) fn start_map_crop(&mut self, cx: &mut Context<Self>) {
        if self.workbench_ui.map_running {
            return;
        }
        let Some(view) = self.active_crop_view() else {
            return;
        };
        let Some(crop) = view.notes.crop.as_ref() else {
            return;
        };
        if crop.result.is_some() {
            return;
        }
        let key = crop.key.clone();
        let selection = view.selection.clone();
        let s_job = selection.clone();
        let k_job = key.clone();
        self.workbench_ui.map_running = true;
        let task = cx.background_executor().spawn(async move {
            if let Some((origin, map)) = &s_job.managed {
                let workbench::MapCrop { bounds, pixels } = map.crop(origin, k_job.point)?;
                return Ok((crop_frames(bounds, &pixels), None));
            }
            let root = s_job
                .project
                .as_deref()
                .ok_or("No project for this texture note.")?;
            let current = || -> Result<(), String> {
                if Book::load(root)?
                    .matching(&s_job.request)
                    .any(|n| n.id == k_job.id && n.point == k_job.point && n.text == k_job.text)
                {
                    Ok(())
                } else {
                    Err("The texture note changed. Reopen this map.".into())
                }
            };
            current()?;
            let (workbench::MapCrop { bounds, pixels }, stamp) =
                workbench::crop_map(&s_job.source, &s_job.request, k_job.point)?;
            current()?;
            Ok::<_, String>((crop_frames(bounds, &pixels), Some(stamp)))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |s, cx| {
                s.workbench_ui.map_running = false;
                let managed_check = if selection.managed.is_some() {
                    s.map_delivery_check(&selection)
                } else {
                    Ok(())
                };
                if let Some(view) = s.active_crop_view()
                    && Arc::ptr_eq(&view.selection, &selection)
                    && (selection.managed.is_some() || view.notes.focused == Some(key.id))
                    && let Some(live) = &mut view.notes.crop
                    && Arc::ptr_eq(&key, &live.key)
                {
                    live.result = Some(result.and_then(|(frames, stamp)| {
                        managed_check?;
                        if let Some(stamp) = stamp {
                            stamp.check(&selection.source)?;
                        }
                        Ok(frames)
                    }));
                }
                s.start_workbench_map(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn set_crop_scale(&mut self, value: u8, cx: &mut Context<Self>) {
        if let Some(v) = self.active_crop_view()
            && let Some(crop) = &mut v.notes.crop
            && (1..=3).contains(&value)
        {
            crop.scale = value;
            cx.notify();
        }
    }

    pub(in crate::workbench_ui) fn map_crop_panel(&self, cx: &mut Context<Self>) -> Option<Div> {
        let view = self.workbench_ui.map_view.as_ref()?;
        let crop = view.notes.crop.as_ref()?;
        let pane = div()
            .flex()
            .flex_1()
            .min_h_0()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(title("Original pixels"))
                    .child(button(
                        "close-map-crop",
                        "Back to map",
                        false,
                        cx,
                        |s, cx| {
                            s.close_map_crop();
                            cx.notify();
                        },
                    )),
            )
            .child(div().overflow_hidden().child(small(crop.key.text.clone())));
        Some(match &crop.result {
            None => pane.child(small(if view.selection.managed.is_some() {
                "Verifying the source image and pinned asset revision…"
            } else {
                "Verifying original map and texture note…"
            })),
            Some(Err(e)) => pane.child(small(format!("Detail not opened: {e}"))),
            Some(Ok(p)) => {
                let b = p.bounds;
                let scale = crop.scale;
                let image = p.images[(scale - 1) as usize].clone();
                let mut scales = div().flex().gap_1().items_center().flex_wrap();
                for i in [1u8, 2, 3] {
                    scales = scales.child(button(
                        ("crop-scale", i as usize),
                        format!("{i}×"),
                        scale == i,
                        cx,
                        move |s, cx| s.set_crop_scale(i, cx),
                    ));
                }
                pane.child(small(format!(
                    "Origin ({}, {}) · {}×{} px · {} pixel ({}, {})",
                    b.x,
                    b.y,
                    b.width,
                    b.height,
                    if view.selection.managed.is_some() {
                        "Selected"
                    } else {
                        "Note"
                    },
                    b.anchor_x,
                    b.anchor_y
                )))
                .child(small(
                    "Top-left origin · decoded 8-bit RGBA · no resampling",
                ))
                .child(scales.child(small(format!(
                    "{scale}× physical pixels. If blank, choose a smaller scale."
                ))))
                .child(
                    div()
                        .min_h_0()
                        .flex_1()
                        .bg(rgb(0x161616))
                        .overflow_hidden()
                        .child(
                            canvas(
                                |_, _, _| {},
                                move |bounds, _, window, _| {
                                    let s = u32::from(scale);
                                    if let Some(rect) = physical_rect(
                                        bounds,
                                        window.scale_factor(),
                                        b.width * s,
                                        b.height * s,
                                    ) {
                                        let _ = window.paint_image(
                                            rect,
                                            Default::default(),
                                            image.clone(),
                                            0,
                                            false,
                                        );
                                    }
                                },
                            )
                            .size_full(),
                        ),
                )
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn integer_expansion_keeps_texels_and_rectangle_uses_device_pixels() {
        let src = image::RgbaImage::from_fn(2, 2, |x, y| {
            image::Rgba([x as u8 * 95, y as u8 * 73, 47, 255])
        });
        let wide = expand_rgba(&src, 3);
        assert_eq!(wide.dimensions(), (6, 6));
        for y in 0..6 {
            for x in 0..6 {
                assert_eq!(
                    wide.get_pixel(x, y).0,
                    [47, (y / 3) as u8 * 73, (x / 3) as u8 * 95, 255]
                );
            }
        }
        let bounds = Bounds::new(point(px(13.71), px(6.11)), size(px(652.20), px(450.0)));
        let r = physical_rect(bounds, 1.25, 384, 384).unwrap();
        let x = f32::from(r.origin.x) * 1.25;
        let y = f32::from(r.origin.y) * 1.25;
        assert!((x - x.round()).abs() < 0.0001 && (y - y.round()).abs() < 0.0001);
        assert!((f32::from(r.size.width) * 1.25 - 384.).abs() < 0.0001);
        for dpr in [1.01, 1.15, 1.25, 1.33, 1.5, 1.75, 2.0] {
            for dim in [7, 127, 128, 256, 384] {
                let r = physical_rect(bounds, dpr, dim, dim).unwrap();
                assert_eq!((f32::from(r.size.width) * dpr).ceil(), dim as f32);
                assert_eq!((f32::from(r.size.height) * dpr).ceil(), dim as f32);
                let actual = f32::from(r.origin.x) * dpr;
                assert_eq!(actual.floor(), actual.round());
            }
        }
        assert!(physical_rect(bounds, 1., 384, 700).is_none());
    }
}
