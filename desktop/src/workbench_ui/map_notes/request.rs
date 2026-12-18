use super::*;
use crate::workbench_markup_export;
use std::path::PathBuf;

impl Studio {
    pub(super) fn texture_request_controls(
        &self,
        v: &MapView,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let n = &v.notes;
        if let Some(book)=&n.character_book {
            let req=&v.selection.request;
            if n.writing || self.import_busy || self.chat.busy() || self.entry.is_some() {
                return None;
            }
            let labels=book.batch_labels();
            let allow_picker=(2..=8).contains(&labels.len());
            let count=(0..labels.len()).filter(|i|!n.character_batch_excluded.contains(i)).count();
            let allow_batch=allow_picker && count>=2;
            let allow_single=workbench_markup_export::character_mask_size_supported(req.width,req.height)
                && !book.strokes().is_empty() && n.brush.overlay.is_some();
            if !allow_picker && !allow_single {return None;}
            let mut row=div().flex().flex_wrap().gap_1();
            if allow_single {
                row=row.child(button("prepare-character-texture-request","Prepare texture request",false,cx,
                    |s,cx|s.open_texture_issue(cx)));
            }
            if allow_batch {
                let title=format!("Request for {count} marked maps");
                row=row.child(button("prepare-character-texture-batch",title,false,cx,
                    |s,cx|s.open_texture_issue_mode(true,cx)));
            }
            if n.character_repair_request.is_some() {
                row=row.child(button("copy-character-texture-request","Copy prompt",false,cx,
                    |s,cx|s.copy_character_texture_request(cx)));
            }
            let mut controls=div().child(row);
            if allow_picker {
                let mut maps=div().mt_1().flex().flex_wrap().gap_1();
                maps=maps.child(div().text_xs().child("Saved maps:"));
                for (i,label) in labels.into_iter().enumerate() {
                    let included=!n.character_batch_excluded.contains(&i);
                    let chars:Vec<_>=label.chars().collect();
                    let text=if chars.len()<=56 {label} else {
                        format!("{}…{}",chars[..32].iter().collect::<String>(),
                            chars[chars.len()-22..].iter().collect::<String>())
                    };
                    let id=gpui::SharedString::from(format!("character-batch-map-{i}"));
                    maps=maps.child(button(id,format!("{} {} · {text}",if included{"✓"}else{"+"},i+1),included,cx,
                        move |s,cx|s.toggle_character_batch_map(i,cx)));
                }
                controls=controls.child(div().id("character-batch-map-list").max_h(px(66.))
                    .overflow_y_scroll().child(maps));
            }
            return Some(controls);
        }
        let origin = &v.selection.managed.as_ref()?.0;
        let book = n.managed_book.as_ref()?;
        if n.writing || self.import_busy || self.chat.busy() || self.entry.is_some() {
            return None;
        }
        if book.marked_map_count(origin) == 0 {
            return None;
        }
        let mut row = div()
            .flex()
            .flex_wrap()
            .gap_1()
            .items_center()
            .child(button(
                "prepare-texture-request",
                "Prepare texture request",
                false,
                cx,
                |s, cx| s.open_texture_issue(cx),
            ));
        if n.repair_request.is_some() {
            row = row.child(button(
                "copy-texture-request",
                "Copy prompt",
                false,
                cx,
                |s, cx| s.copy_texture_request(cx),
            ));
        }
        Some(row)
    }

    fn toggle_character_batch_map(&mut self,index:usize,cx:&mut Context<Self>) {
        if self.entry.is_some(){return;}
        let Some(v)=self.active_map_notes() else{return;};
        let Some(book)=&v.notes.character_book else{return;};
        if v.notes.writing || index>=book.batch_labels().len(){return;}
        if !v.notes.character_batch_excluded.remove(&index){v.notes.character_batch_excluded.insert(index);}
        cx.notify();
    }

    fn open_texture_issue(&mut self,cx:&mut Context<Self>){
        self.open_texture_issue_mode(false,cx);
    }

    fn open_texture_issue_mode(&mut self,batch:bool,cx:&mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(v) = self.active_map_notes() else {
            return;
        };
        let n = &mut v.notes;
        let mut chosen=None;
        let ready=match (&v.selection.managed,&n.managed_book,&n.character_book) {
            (_,_,Some(book)) if batch && v.selection.character.is_some()=>{
                let count=book.batch_labels().len();
                let ids=(0..count).filter(|i|!n.character_batch_excluded.contains(i)).collect::<Vec<_>>();
                let ready=(2..=8).contains(&count) && ids.len()>=2;
                if ready {chosen=Some((book.clone(),ids));}
                ready
            }
            _ if batch=>false,
            (Some((origin,_)),Some(book),_)=>book.marked_map_count(origin)>0,
            (_,_,Some(book)) if v.selection.character.is_some()=>!book.strokes().is_empty() && n.brush.overlay.is_some(),
            _=>false,
        };
        if n.writing || n.brush.path().is_some() || !ready {return;}
        n.character_batch_selection=chosen;
        let prior = n.repair_issue.clone();
        self.show_path(PathAction::WorkbenchTextureIssue, cx);
        if let Some(entry) = &mut self.entry {
            entry.value = prior;
        }
    }

    pub(crate) fn submit_texture_issue(&mut self, value: &str, cx: &mut Context<Self>) {
        let value = value.replace("\r\n", "\n");
        let text = value.trim();
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if v.notes.writing || (v.notes.character_book.is_none()
            && (v.selection.managed.is_none() || v.notes.managed_book.is_none())) {
            return;
        }
        if !workbench_markup_export::valid_description(text) {
            self.show_path(PathAction::WorkbenchTextureIssue, cx);
            if let Some(entry) = &mut self.entry {
                entry.value = value;
            }
            self.status = Some("Describe the defect in up to 2,000 characters.".into());
            cx.notify();
            return;
        }
        v.notes.repair_issue = text.into();
        v.notes.repair_request = None;
        v.notes.character_repair_request=None;
        self.show_path(PathAction::WorkbenchTextureRequest, cx);
    }

    pub(crate) fn prepare_workbench_texture_request(
        &mut self,
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if let Some((batch,selected))=v.notes.character_batch_selection.take() {
            if v.selection.character.is_none() || v.notes.writing || v.notes.brush.path().is_some()
                || !workbench_markup_export::valid_description(&v.notes.repair_issue) ||
                v.notes.character_book.as_ref().is_none_or(|b|!Arc::ptr_eq(&batch,b)) {
                self.status=Some("The saved map selection changed. Open the batch request again.".into());
                cx.notify();
                return;
            }
            let count=selected.len();
            let note=v.notes.repair_issue.clone();
            self.import_busy=true;
            self.status=Some(format!("Checking {count} marked maps and approved Color references…"));
            cx.notify();
            let job=cx.background_executor().spawn(async move{batch.save_batch(&selected,&note,&destination)});
            cx.spawn(async move|owner,cx|{
                let result=job.await;
                let _=owner.update(cx,|s,cx|{
                    s.import_busy=false;
                    s.status=Some(match result {
                        Ok(path)=>{
                            let name=path.file_name().and_then(|n|n.to_str()).unwrap_or("the selected folder");
                            format!("Saved request.md and {count} verified maps in {name}. Nothing sent.")
                        }
                        Err(why)=>format!("Texture batch request not saved: {why}"),
                    });
                    cx.notify();
                });
            }).detach();
            return;
        }
        if let (Some(origin),Some(book))=(v.selection.character.clone(),v.notes.character_book.clone()) {
            if v.notes.writing || v.notes.brush.path().is_some() || book.strokes().is_empty()
                || !workbench_markup_export::valid_description(&v.notes.repair_issue) {
                return;
            }
            let note=v.notes.repair_issue.clone();
            let req=v.selection.request.clone();
            let selection=v.selection.clone();
            self.import_busy=true;
            self.status=Some("Checking the exact map mask and Color references…".into());
            cx.notify();
            let job=cx.background_executor().spawn(async move {
                let package=crate::production::character_texture_package::save_character_marked_request(
                    &origin.root,&origin.project,&origin.card,origin.revision,&origin.artifact,
                    &req.material,req.channel,&req.payload_sha256,&book,&note,&destination
                )?;
                let prepared=crate::production::prepared_character_request::PreparedCharacterRequest::register(
                    &origin.root,&origin.project,&origin.card,origin.revision,&origin.artifact,&note,
                    package.folder(),&package.manifest,&book
                );
                Ok::<_,String>((package.folder().to_path_buf(),prepared))
            });
            cx.spawn(async move|owner,cx|{
                let result=job.await;
                let _=owner.update(cx,|s,cx|{
                    s.import_busy=false;
                    s.status=Some(match result {
                        Ok((path,prepared))=>{
                            let copy_ready=prepared.is_ok();
                            if let Some(view)=s.workbench_ui.map_view.as_mut()
                                && Arc::ptr_eq(&view.selection,&selection) {
                                view.notes.character_repair_request=prepared.ok().map(Arc::new);
                            }
                            let name=path.file_name().and_then(|n|n.to_str()).unwrap_or("the selected folder");
                            if copy_ready {
                                format!("Saved request.md in {name}. Nothing sent.")
                            } else {
                                format!("Saved request.md in {name}. Could not verify it for copying.")
                            }
                        }
                        Err(why)=>format!("Texture request not saved: {why}"),
                    });
                    cx.notify();
                });
            }).detach();
            return;
        }
        let (Some((origin, map)), Some(book)) =
            (v.selection.managed.clone(), v.notes.managed_book.clone())
        else {
            return;
        };
        if v.notes.writing || v.notes.brush.path().is_some() || v.notes.repair_issue.is_empty() {
            return;
        }
        let issue = v.notes.repair_issue.clone();
        let selection = v.selection.clone();
        self.import_busy = true;
        self.status = Some("Preparing a local request and checking texture attachments…".into());
        cx.notify();
        let job = cx.background_executor().spawn(async move {
            workbench_markup_export::prepare_request(&origin, &book, &map, &issue, &destination)
        });
        cx.spawn(async move |entity, cx| {
            let result = job.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                s.status = Some(match result {
                    Ok(package) => {
                        if let Some(v) = &mut s.workbench_ui.map_view
                            && Arc::ptr_eq(&v.selection, &selection)
                        {
                            v.notes.repair_request = package.request.map(Arc::new);
                        }
                        format!(
                            "Texture request saved locally: {}",
                            package.folder.join("request.md").display()
                        )
                    }
                    Err(e) => format!("Texture request not prepared: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn browse_texture_destination(&mut self, cx: &mut Context<Self>) {
        let Some(action) = self.entry.as_ref().map(|e| e.action) else {
            return;
        };
        if !matches!(
            action,
            PathAction::WorkbenchMarkupExport(_)
                | PathAction::WorkbenchTextureRequest
                | PathAction::WorkbenchTextureCopyAudit
        ) {
            return;
        }
        let Some(view) = self.active_map_notes() else {
            return;
        };
        let selection = view.selection.clone();
        let reply = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select a texture package folder".into()),
        });
        cx.spawn(async move |entity, cx| {
            let result = reply.await;
            let _ = entity.update(cx, |s, cx| {
                if s.entry.as_ref().map(|e| e.action) != Some(action)
                    || s.active_map_notes()
                        .is_none_or(|v| !Arc::ptr_eq(&v.selection, &selection))
                {
                    return;
                }
                match result {
                    Ok(Ok(Some(mut paths))) if paths.len() == 1 => {
                        s.entry = None;
                        let path = paths.remove(0);
                        match action {
                            PathAction::WorkbenchMarkupExport(all) => {
                                s.export_workbench_markup(path, all, cx)
                            }
                            PathAction::WorkbenchTextureRequest => {
                                s.prepare_workbench_texture_request(path, cx)
                            }
                            PathAction::WorkbenchTextureCopyAudit => {
                                s.audit_workbench_texture_copy(path, cx)
                            }
                            _ => (),
                        }
                    }
                    Ok(Ok(_)) => (),
                    _ => {
                        s.status = Some(
                            "The folder picker is unavailable. Paste an absolute path instead."
                                .into(),
                        );
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn copy_character_texture_request(&mut self,cx:&mut Context<Self>) {
        if self.entry.is_some() {return;}
        let Some(v)=self.active_map_notes() else {return;};
        if v.notes.writing || v.notes.brush.path().is_some() {return;}
        let (Some(request),Some(book))=(v.notes.character_repair_request.clone(),v.notes.character_book.clone()) else {return;};
        let selection=v.selection.clone();
        self.import_busy=true;
        self.status=Some("Checking the saved Character texture request…".into());
        cx.notify();
        let task=cx.background_executor().spawn(async move {request.verify_for_copy(&book)});
        cx.spawn(async move|owner,cx|{
            let result=task.await;
            let _=owner.update(cx,|s,cx|{
                s.import_busy=false;
                let current=s.workbench_ui.map_view.as_ref().is_some_and(|v|Arc::ptr_eq(&v.selection,&selection));
                if s.page!=Page::Workbench || !current {
                    s.status=None;
                } else {
                    s.status=Some(match result.and_then(|checked|checked.at_clipboard()) {
                        Ok(text)=>{
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                            "Character texture prompt copied. Nothing sent.".into()
                        }
                        Err(why)=>format!("Texture prompt not copied: {why}"),
                    });
                }
                cx.notify();
            });
        }).detach();
    }

    fn copy_texture_request(&mut self, cx: &mut Context<Self>) {
        if self.entry.is_some() {
            return;
        }
        let Some(v) = self.active_map_notes() else {
            return;
        };
        if v.notes.writing || v.notes.brush.path().is_some() {
            return;
        }
        let (Some((origin, _)), Some(book), Some(prepared)) = (
            v.selection.managed.clone(),
            v.notes.managed_book.clone(),
            v.notes.repair_request.clone(),
        ) else {
            return;
        };
        let selection = v.selection.clone();
        self.import_busy = true;
        self.status = Some("Rechecking the saved texture request…".into());
        cx.notify();
        let task = cx
            .background_executor()
            .spawn(async move { prepared.verified_text(&origin, &book) });
        cx.spawn(async move |entity, cx| {
            let result = task.await;
            let _ = entity.update(cx, |s, cx| {
                s.import_busy = false;
                if s.workbench_ui
                    .map_view
                    .as_ref()
                    .is_none_or(|v| !Arc::ptr_eq(&v.selection, &selection))
                {
                    s.status = Some(
                        "Texture request was not copied because the displayed map changed.".into(),
                    );
                    cx.notify();
                    return;
                }
                let result = result.and_then(|text| s.map_delivery_check(&selection).map(|_| text));
                s.status = Some(match result {
                    Ok(text) => {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        "Texture request copied. Nothing was sent.".into()
                    }
                    Err(e) => format!("Texture request not copied: {e}"),
                });
                cx.notify();
            });
        })
        .detach();
    }
}
