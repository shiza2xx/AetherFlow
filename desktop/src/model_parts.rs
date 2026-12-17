//! Draft pure grouping for known GLB mesh-node owners. No lookup by name.
use std::collections::BTreeMap;

const SCENE_PAGE: usize = 24;
const MAX_BYTES: usize = 160;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all="camelCase")]
pub(crate) struct PartRow {
    pub node: usize,
    pub label: String,
    pub primitive_count: usize,
}

pub(crate) fn scene_rows<'a>(owners: impl Iterator<Item=(usize, &'a str)>) -> Vec<PartRow> {
    let mut parts: BTreeMap<usize,PartRow> = BTreeMap::new();
    for (node,label) in owners {
        let entry=parts.entry(node).or_insert_with(|| {
            let mut text=String::new();
            for ch in label.trim().chars().filter(|c|!c.is_control()) {
                if text.len()+ch.len_utf8()>MAX_BYTES {break;}
                text.push(ch);
            }
            if text.is_empty() { text="Mesh".into(); }
            PartRow {node,label:text,primitive_count:0}
        });
        entry.primitive_count=entry.primitive_count.saturating_add(1);
    }
    parts.into_values().collect()
}

pub(crate) fn exact_row(rows:&[PartRow],node:usize) -> Option<&PartRow> {
    rows.iter().find(|row|row.node==node)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn groups_material_primitives_without_conflating_identical_names() {
        let rows=scene_rows([(7,"Sleeve"),(3,"Same"),(7,"Sleeve"),(9,"Same"),(10,"\n")].into_iter());
        assert_eq!(rows.iter().map(|r|r.node).collect::<Vec<_>>(),[3,7,9,10]);
        assert_eq!(exact_row(&rows,7).unwrap().primitive_count,2);
        assert_eq!(exact_row(&rows,3).unwrap().label,"Same");
        assert_eq!(exact_row(&rows,9).unwrap().label,"Same");
        assert_eq!(exact_row(&rows,10).unwrap().label,"Mesh");
        assert!(exact_row(&rows,0).is_none());
    }

    #[test]
    fn display_limits_do_not_discard_actual_node_identity() {
        let long="史".repeat(100);
        let rows=scene_rows((0..128).rev().map(|node|(node,long.as_str())));
        assert_eq!(rows.len(),128);
        assert!(rows[0].label.len()<=MAX_BYTES);
        assert_eq!(exact_row(&rows,127).unwrap().node,127);
        assert_eq!(exact_row(&rows,0).unwrap().node,0);
    }
}

use crate::{MUTED, Page, Studio, button, small, workspace::Slot};
use gpui::{Context, Div, EntityId, ParentElement, SharedString, Styled, div, prelude::*, px, rgb};

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Owner {
    pub project: String,
    pub card: String,
    pub slot: Slot,
    pub revision: String,
    pub surface: EntityId,
}

#[derive(Clone)]
pub(crate) struct Selection {
    owner: Owner,
    node: usize,
}

impl Studio {
    fn scene_owner(&self) -> Option<Owner> {
        if self.page!=Page::Review || self.asset_comparison.active() || self.glb.is_none()
        {
            return None;
        }
        let project=self.project.as_ref()?;
        if self.catalog_root.as_ref()!=Some(&project.root) {return None;}
        let card=if self.in_character_scope() {
            self.catalog.selected()?.id.clone()
        } else if self.in_asset_scope() {
            self.assets.selected()?.id.clone()
        } else {return None;};
        let slot=self.slot?;
        Some(Owner {project:project.info.id.clone(),card,slot,
            revision:self.review_state.get(slot)?.id().into(),
            surface:self.surface.as_ref()?.entity_id()})
    }

    pub(crate) fn selectable_scene(&self) -> Option<Owner> {
        if self.import_busy || self.chat.busy() || self.entry.is_some() || self.drag.is_some()
            || self.archive_ui.open || self.viewport_capture.camera_change_blocked()
        {
            return None;
        }
        self.scene_owner()
    }

    pub(crate) fn retire_stale_scene_selection(&mut self) {
        let owner=self.scene_owner();
        self.live_ui_context.scene_observe(self.selectable_scene().as_ref());
        if self.scene_part.as_ref().is_some_and(|s|owner.as_ref()!=Some(&s.owner)) {
            self.scene_part=None;
            self.live_ui_context.scene_changed();
        }
        if self.scene_part_page.as_ref().is_some_and(|(from,_)|owner.as_ref()!=Some(from)) {
            self.scene_part_page=None;
            self.live_ui_context.scene_changed();
        }
    }

    fn choose_scene_page(&mut self, owner:&Owner, page:usize, cx:&mut Context<Self>) {
        if self.selectable_scene().as_ref()!=Some(owner) {return;}
        self.live_ui_context.scene_changed();
        self.scene_part_page=Some((owner.clone(),page));
        cx.notify();
    }

    /// Only in-memory selection of one native hierarchy row.
    /// It doesn't alter raster materials, visibility, camera, or model custody.
    fn choose_scene_node(&mut self, owner:&Owner, node:Option<usize>, cx:&mut Context<Self>) {
        if self.selectable_scene().as_ref()!=Some(owner) {return;}
        self.scene_part=match node {
            Some(node) => {
                let Some(scene)=self.glb.as_ref() else {return;};
                let rows=scene_rows(scene.parts.iter().filter_map(|p|p.owner.as_ref().map(|(i,n)|(*i,n.as_ref()))));
                if exact_row(&rows,node).is_none() {return;}
                Some(Selection {owner:owner.clone(),node})
            }
            None => None,
        };
        self.live_ui_context.scene_changed();
        cx.notify();
    }

    pub(crate) fn scene_page_rows(&self, owner:&Owner) -> Vec<PartRow> {
        let Some(scene)=self.glb.as_ref() else {return Vec::new();};
        let page=self.scene_part_page.as_ref().filter(|(from,_)|from==owner).map_or(0,|(_,p)|*p);
        scene_rows(scene.parts.iter().filter_map(|p|p.owner.as_ref().map(|(i,n)|(*i,n.as_ref()))))
            .into_iter().skip(page.saturating_mul(SCENE_PAGE)).take(SCENE_PAGE).collect()
    }

    pub(crate) fn choose_remote_scene_node(&mut self, owner:&Owner,node:usize,cx:&mut Context<Self>) -> bool {
        if exact_row(&self.scene_page_rows(owner),node).is_none() {return false;}
        self.choose_scene_node(owner,Some(node),cx);
        self.scene_part.as_ref().is_some_and(|s|s.owner==*owner && s.node==node)
    }

    pub(crate) fn review_scene_parts(&self, scene:&crate::glb::Scene,cx:&mut Context<Self>) -> Div {
        let mut panel=div().flex().flex_col().gap_1();
        let list=div().id("mesh-list").flex().flex_col().gap_1().max_h(px(180.)).overflow_y_scroll();
        if let Some(owner)=self.scene_owner() {
            let rows=scene_rows(scene.parts.iter().filter_map(|p|p.owner.as_ref().map(|(i,n)|(*i,n.as_ref()))));
            let selected=self.scene_part.as_ref().filter(|s|s.owner==owner).and_then(|s|exact_row(&rows,s.node));
            if let Some(row)=selected {
                let saved_owner=owner.clone();
                panel=panel.child(div().id("scene-selection-indicator").relative().flex().flex_col().gap_1()
                    .child(div().text_size(px(11.)).truncate().child(format!("Selected #{} · {}",row.node,row.label)))
                    .children(self.live_ui_context.scene_selection_paint(&owner,row))
                    .child(button("scene-clear-selection","Clear",false,cx,
                        move |s,cx|s.choose_scene_node(&saved_owner,None,cx))));
            }
            if !rows.is_empty() {
                let pages=rows.len().div_ceil(SCENE_PAGE);
                let page=self.scene_part_page.as_ref().filter(|(from,_)|*from==owner)
                    .map_or(0,|(_,page)| *page).min(pages-1);
                if pages>1 {
                    let prev=owner.clone();
                    let next=owner.clone();
                    panel=panel.child(div().flex().flex_wrap().gap_1()
                        .children((page>0).then(||button("scene-parts-prev","«",false,cx,
                            move |s,cx|s.choose_scene_page(&prev,page-1,cx))))
                        .child(small(format!("{}/{}",page+1,pages)))
                        .children((page+1<pages).then(||button("scene-parts-next","»",false,cx,
                            move |s,cx|s.choose_scene_page(&next,page+1,cx)))));
                }
                return panel.child(list.children(rows.into_iter().skip(page*SCENE_PAGE).take(SCENE_PAGE).map(|row| {
                    let is_selected=self.scene_part.as_ref().is_some_and(|s|s.owner==owner && s.node==row.node);
                    let exact=owner.clone();
                    let node=row.node;
                    div().id(SharedString::from(format!("scene-part-{}",node)))
                        .border_1().border_color(rgb(if is_selected {0x8e8e8e} else {crate::PANEL}))
                        .bg(rgb(if is_selected {0x303030} else {crate::PANEL}))
                        .text_color(rgb(if is_selected {crate::WHITE} else {MUTED}))
                        .text_size(px(11.)).px_1().truncate().cursor_pointer()
                        .on_click(cx.listener(move|s,_,_,cx|s.choose_scene_node(&exact,Some(node),cx)))
                        .child(format!("#{} · {}",node,row.label.replace('_'," ")))
                })));
            }
        }
        panel.child(list.children(scene.nodes.iter().map(|n|small(n.replace('_'," ")).text_color(rgb(MUTED)))))
    }
}
