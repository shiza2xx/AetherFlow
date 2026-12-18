//! Legacy annotation read surface for the native Character brush book.
//! This reads bounded draft metadata under an exact active Character seal.
use super::*;
use crate::workbench::{MapRequest,MapStatus};
use serde_json::{Value,json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields,rename_all="camelCase")]
pub(crate) struct CharacterBrushQuery {
    pub(crate) project_id:String,
    pub(crate) character_id:String,
    pub(crate) expected_revision:u64,
    pub(crate) artifact_id:String,
    #[serde(default)]
    pub(crate) draft_sha256:Option<String>,
    #[serde(default)]
    pub(crate) stroke_offset:Option<usize>,
    #[serde(default)]
    pub(crate) stroke_limit:Option<usize>,
    #[serde(default)]
    pub(crate) offset:usize,
    #[serde(default="default_limit")]
    pub(crate) limit:usize,
}
fn default_limit()->usize{24}

fn receipt(q:&CharacterBrushQuery,row:&Draft)->R<String> {
    let value=json!({"format":1,"projectId":q.project_id,"characterId":q.character_id,
        "sourceSha256":q.artifact_id,"routeRevision":q.expected_revision,"draft":row});
    Ok(digest(&serde_json::to_vec(&value).map_err(err)?))
}

pub(crate) fn read_drafts(root:&Path, project:&str,q:CharacterBrushQuery)->R<Value> {
    if q.project_id!=project || !valid_digest(&q.artifact_id)
        || q.offset>MAX_DRAFTS || !(1..=32).contains(&q.limit)
        || q.draft_sha256.as_ref().is_some_and(|sha|!valid_digest(sha))
        || q.stroke_offset.is_some_and(|n|n>workbench_brush::MAX_STROKES)
        || q.stroke_limit.is_some_and(|n|!(1..=8).contains(&n))
        || q.draft_sha256.is_none() && (q.stroke_offset.is_some() || q.stroke_limit.is_some()) {
        return Err("Supply the exact Character, Texture repair source and valid draft scope.".into());
    }
    let scope=RigMcpScope::new(root,project,&q.character_id,q.expected_revision)?;
    let (references,route)=scope.load()?;
    if route.character_workbench_source_id()!=Some(q.artifact_id.as_str())
        || route.pending_character_correction().is_some() {
        return Err("Choose the exact approved Texture repair BLEND and finish any pending correction.".into());
    }
    let (index,index_reads)=projects::capture_project_reads(root,||Index::load(root))?;
    let selected:Vec<_>=index.drafts.iter().filter(|r|
        r.key.character==q.character_id && r.key.model==q.artifact_id).collect();
    if selected.is_empty() && q.draft_sha256.is_some() {
        return Err("No such saved Character draft on this exact source.".into());
    }
    if selected.is_empty() {
        super::super::character_workbench_context(root,project,&q.character_id,q.expected_revision,&q.artifact_id)?;
    } else {
        // Saved manifests alone do not prove that a Material/Image name is
        // still semantically bound to the packed map in the actual BLEND.
        let inspected=super::super::inspect_character_workbench(root,project,&q.character_id,
            q.expected_revision,&q.artifact_id)?;
        let mut verified=HashSet::new();
        for (i,m) in inspected.inspection.materials.iter().enumerate() {
            for (j,_) in m.bindings.iter().enumerate().filter(|(_,b)|b.status==MapStatus::Verified) {
                if let Some(map)=MapRequest::from_inspection(&inspected.inspection,i,j){verified.insert(map);}
            }
        }
        if selected.iter().any(|r|!verified.contains(&r.key.map)) {
            return Err("A saved draft does not match a verified original map binding.".into());
        }
    }
    let summarize=|row:&Draft|->R<Value>{
        let map=&row.key.map;
        Ok(json!({"draftSha256":receipt(&q,row)?,"material":map.material,"channel":map.channel,
            "image":map.image,"colorSpace":map.color_space,"mapSha256":map.payload_sha256,
            "width":map.width,"height":map.height,"canExportOriginalSizeMask":
                crate::workbench_markup_export::character_mask_size_supported(map.width,map.height),
            "strokeCount":row.strokes.len(),"pointCount":row.strokes.iter().map(|s|s.points.len()).sum::<usize>()}))
    };
    let data=if let Some(expected)=q.draft_sha256.as_ref(){
        let mut found=None;
        for row in &selected {
            if &receipt(&q,row)?==expected {found=Some(*row);break;}
        }
        let row=found.ok_or("The exact Character draft changed or belongs to another source.")?;
        let offset=q.stroke_offset.unwrap_or(0);
        let limit=q.stroke_limit.unwrap_or(4);
        let page:Vec<_>=row.strokes.iter().skip(offset).take(limit).collect();
        let next=offset+page.len();
        json!({"draft":summarize(row)?,"strokeSummaries":row.strokes.iter().map(|s|
            json!({"mode":s.mode,"radius":s.radius,"pointCount":s.points.len()})).collect::<Vec<_>>(),
            "strokes":page,"strokePagination":{"offset":offset,"limit":limit,"total":row.strokes.len(),
                "nextOffset":(next<row.strokes.len()).then_some(next)}})
    } else {
        let rows=selected.iter().skip(q.offset).take(q.limit).map(|row|summarize(row)).collect::<R<Vec<_>>>()?;
        let next=q.offset+rows.len();
        json!({"drafts":rows,"pagination":{"offset":q.offset,"limit":q.limit,"total":selected.len(),
                    "nextOffset":(next<selected.len()).then_some(next)}})
    };
    scope.recheck(&references,&route,&[])?;
    super::super::character_workbench_context(root,project,&q.character_id,q.expected_revision,&q.artifact_id)?;
    index_reads.recheck(root).map_err(|_|"The saved Character brush book changed while it was being read.")?;
    if Index::load(root)?!=index {
        return Err("The saved Character brush book changed while it was being read.".into());
    }
    Ok(json!({"scope":"savedNativeCharacterBrushDrafts","projectId":project,
        "characterId":q.character_id,"workflowRevision":q.expected_revision,"artifactId":q.artifact_id,
        "coordinateConvention":"zero-based original image pixels, top-left origin","readOnly":true,
        "strokeCoordinatesIncluded":q.draft_sha256.is_some(),"legacyOperationsIncluded":false,"projectFilesWritten":false,"temporaryLocalInspection":!selected.is_empty(),
        "startsAgent":false,"data":data}))
}


impl CharacterBrushBook {
    fn selected_source_drafts(&self)->impl Iterator<Item=&Draft>{
        self.index.drafts.iter().filter(|d|d.key.character==self.key.character &&
            d.key.model==self.key.model && !d.strokes.is_empty())
    }

    pub(crate) fn batch_labels(&self)->Vec<String>{
        self.selected_source_drafts().map(|d|format!("{} · {:?} · {}",d.key.map.material,
            d.key.map.channel,d.key.map.image)).collect()
    }

    pub(super) fn batch_request(&self,selected:&[usize],note:&str)->R<super::super::registered_masked_request::PrepareCharacterMasked>{
        // The UI displays and authorizes this exact snapshot, not whatever maps
        // happen to exist when the destination chooser closes.
        self.with_index_guard(||Ok(()))?;
        let scope=CharacterBrushQuery {
            project_id:self.project.clone(),character_id:self.key.character.clone(),expected_revision:self.revision,
            artifact_id:self.key.model.clone(),draft_sha256:None,stroke_offset:None,stroke_limit:None,offset:0,limit:1,
        };
        let source=self.selected_source_drafts().collect::<Vec<_>>();
        if !(2..=8).contains(&selected.len()) || selected.windows(2).any(|w|w[0]>=w[1]) {
            return Err("Select two to eight distinct saved map drafts.".into());
        }
        let draft_sha256s=selected.iter().map(|i|source.get(*i).ok_or("The selected map draft is missing.".into())
            .and_then(|draft|receipt(&scope,draft))).collect::<R<Vec<_>>>()?;
        Ok(super::super::registered_masked_request::PrepareCharacterMasked::batch(
            scope.project_id,scope.character_id,scope.expected_revision,scope.artifact_id,draft_sha256s,note.into()))
    }

    pub(crate) fn save_batch(&self,selected:&[usize],note:&str,out:&Path)->R<PathBuf>{
        let query=self.batch_request(selected,note)?;
        super::super::registered_masked_request::save_character_masked_batch(&self.root,&self.project,query,out)
    }
}

pub(crate) fn resolve_current_draft(root:&Path, project:&str, q:&CharacterBrushQuery)->R<CharacterBrushBook>{
    if q.project_id!=project {
        return Err("The request belongs to a different project.".into());
    }
    let token=q.draft_sha256.as_deref().filter(|s|valid_digest(s))
        .ok_or("Pass a fresh Character draftSha256 from the exact annotation list.")?;
    let index=Index::load(root)?;
    for row in index.drafts.iter().filter(|r|r.key.character==q.character_id&&r.key.model==q.artifact_id) {
        if receipt(q,row)?!=token {continue;}
        let book=CharacterBrushBook::load(root,project,&q.character_id,q.expected_revision,&q.artifact_id,&row.key.map)?;
        if book.index!=index {
            return Err("The saved Character brush draft changed. Read its exact receipt again.".into());
        }
        return Ok(book);
    }
    Err("The exact Character brush draft changed or belongs to another source.".into())
}
