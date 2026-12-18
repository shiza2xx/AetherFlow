//! Independent decoded-pixel verification for a saved Character texture mask.
use super::*;
use crate::projects;
use image::{ColorType,ImageFormat,ImageReader};
use std::io::Cursor;

const MAX_FILE:usize=64*1024*1024;

fn read_8bit(data:&[u8],features:&[ImageFormat],size:(u32,u32))->R<image::DynamicImage>{
    if data.is_empty() || data.len()>MAX_FILE
        || !crate::workbench_markup_export::character_mask_size_supported(size.0,size.1) {
        return Err("The exact texture exceeds the bounded mask read-back budget.".into());
    }
    let mut reader=ImageReader::new(Cursor::new(data)).with_guessed_format().map_err(err)?;
    if reader.format().is_none_or(|format|!features.contains(&format)){
        return Err("The checked source and candidate must be 8-bit PNG or JPEG; the mask must be PNG.".into());
    }
    let mut limits=image::Limits::default();
    limits.max_image_width=Some(size.0);
    limits.max_image_height=Some(size.1);
    limits.max_alloc=Some(96*1024*1024);
    reader.limits(limits);
    let image=reader.decode().map_err(err)?;
    if (image.width(),image.height())!=size
        || !matches!(image.color(),ColorType::L8|ColorType::La8|ColorType::Rgb8|ColorType::Rgba8) {
        return Err("The source, candidate and mask must keep the exact 8-bit image dimensions.".into());
    }
    Ok(image)
}

fn verify_pixels(original:&[u8],mask:&[u8],candidate:&[u8],size:(u32,u32))->R<(u64,u64)>{
    let formats=[ImageFormat::Png,ImageFormat::Jpeg];
    let before=read_8bit(original,&formats,size)?.into_rgba8();
    let returned=read_8bit(candidate,&formats,size)?.into_rgba8();
    let mask=read_8bit(mask,&[ImageFormat::Png],size)?;
    if mask.color()!=ColorType::L8 {return Err("The saved mask must be an exact one-channel binary PNG.".into());}
    let mask=mask.into_luma8();
    let (mut selected,mut changed)=(0,0);
    for ((source,output),marker) in before.pixels().zip(returned.pixels()).zip(mask.pixels()){
        let white=match marker[0]{0=>false,255=>true,_=>return Err("The saved mask contains a non-binary pixel.".into())};
        if source[3]!=output[3] {return Err("The candidate changed protected alpha.".into());}
        if white {
            selected+=1;
            if source!=output {changed+=1;}
        }else if source!=output {
            return Err("The candidate has changed decoded pixels outside the saved mask.".into());
        }
    }
    if selected==0 || changed==0 {return Err("The exact mask has no painted change in this candidate.".into());}
    Ok((selected,changed))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ExtendedColorType,ImageEncoder};
    fn png(p:&[u8],w:u32,h:u32,color:ExtendedColorType)->Vec<u8>{
        let mut b=Vec::new();
        image::codecs::png::PngEncoder::new(&mut b).write_image(p,w,h,color).unwrap();
        b
    }
    fn jpeg(p:&[u8],w:u32,h:u32,q:u8)->Vec<u8>{
        let mut b=Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut b,q).encode(p,w,h,ExtendedColorType::Rgb8).unwrap();
        b
    }

    #[test]
    fn original_jpeg_requires_exact_decoded_protected_pixels() {
        let (w,h)=(19,13);
        let mut raw=Vec::new();
        for y in 0..h {for x in 0..w {
            raw.extend([((x*13+y*71)%251) as u8,((x*38+y*5)%253) as u8,((x*y*3+43)%255) as u8]);
        }}
        let src=jpeg(&raw,w,h,88);
        let mut encoded=image::load_from_memory(&src).unwrap().into_rgb8().into_raw();
        let mut mask=vec![0;(w*h) as usize];
        for y in 4..9{for x in 7..10{
            let i=(y*w+x) as usize;mask[i]=255;encoded[3*i]^=0x60;
        }}
        let selected=png(&mask,w,h,ExtendedColorType::L8);
        let intact=png(&encoded,w,h,ExtendedColorType::Rgb8);
        assert_eq!(verify_pixels(&src,&selected,&intact,(w,h)).unwrap(),(15,15));
        let drift=jpeg(&encoded,w,h,91);
        assert!(verify_pixels(&src,&selected,&drift,(w,h)).unwrap_err().contains("outside the saved mask"));
        assert!(verify_pixels(&src,&selected,&src,(w,h)).unwrap_err().contains("no painted change"));
    }

    #[test]
    fn alpha_and_binary_mask_are_protected_even_for_noncolor_data() {
        let size=(2,2);
        let before=[128,128,255,255, 120,117,251,154, 139,104,248,0, 127,120,254,190];
        let mut after=before;after[0]=148;
        let source=png(&before,2,2,ExtendedColorType::Rgba8);
        let alpha_mask=png(&[255,0,0,0],2,2,ExtendedColorType::L8);
        assert_eq!(verify_pixels(&source,&alpha_mask,&png(&after,2,2,ExtendedColorType::Rgba8),size).unwrap(),(1,1));
        after[3]=254;
        assert!(verify_pixels(&source,&alpha_mask,&png(&after,2,2,ExtendedColorType::Rgba8),size).unwrap_err().contains("alpha"));
        after[3]=255;
        let gray=png(&[255,127,0,0],2,2,ExtendedColorType::L8);
        assert!(verify_pixels(&source,&gray,&png(&after,2,2,ExtendedColorType::Rgba8),size).unwrap_err().contains("non-binary"));
    }
}

use serde_json::{Value,json};
use std::collections::BTreeSet;

struct Target {
    map:Value,
    original:Artifact,
    mask:Artifact,
    selected:u64,
}
pub(super) struct MaskedReturn {
    id:String,
    manifest_sha256:String,
    card:PathBuf,
    targets:Vec<Target>,
    reads:projects::DeliveryReads,
}

fn read_registered(root:&Path,relative:&Path,bytes:u64,hash:&str,limit:u64)->R<Vec<u8>>{
    if !valid_digest(hash) || bytes==0 || bytes>limit {
        return Err("Missing exact bounded texture return evidence.".into());
    }
    let mut out=Vec::new();
    let (count,digest)=projects::stream(projects::open_regular_member(root,relative)?,&mut out,bytes)?;
    if count!=bytes || digest!=hash {
        return Err("Saved texture repair evidence changed.".into());
    }
    Ok(out)
}

impl MaskedReturn {
    pub(super) fn open(root:&Path,character:&str,source:&str,route:&Route,id:&str)->R<Self>{
        let record=route.masked_requests.iter().find(|r|r.intent_sha256==id && r.source_sha256==source)
            .ok_or("Select a saved masked request for this exact Character and approved source.")?;
        let card=Path::new("characters").join(character);
        let (targets,reads)=projects::capture_project_reads(root,||{
            // Pin every member; neither the visual overlay nor request text can
            // silently turn into an alternate mask or an unregistered path.
            for a in record.artifacts(){
                let relative=a.path(&card);
                let (bytes,digest)=projects::stream(projects::open_regular_member(root,&relative)?,io::sink(),a.bytes)?;
                if bytes!=a.bytes || digest!=a.sha256 {return Err("Registered texture request files changed.".into());}
            }
            let data=read_registered(root,&record.manifest.path(&card),record.manifest.bytes,
                &record.manifest.sha256,48*1024)?;
            let doc:Value=serde_json::from_slice(&data).map_err(err)?;
            if doc["intentSha256"]!=id || doc["source"]["artifactId"]!=source {
                return Err("The saved masked request manifest names a different Character source.".into());
            }
            let rows=match doc["format"].as_u64(){
                Some(1)=>std::slice::from_ref(&doc),
                Some(2)=>doc["targets"].as_array().ok_or("Missing verified texture targets.")?.as_slice(),
                _=>return Err("Unknown masked request format.".into()),
            };
            let members:Vec<_>=record.map_files().collect();
            if rows.len()!=members.len() || !(1..=8).contains(&rows.len()){
                return Err("The request's exact map count changed.".into());
            }
            let mut seen=BTreeSet::new();
            let mut targets=Vec::new();
            for (row,(original,mask)) in rows.iter().zip(members){
                let m=&row["map"];
                let key=(m["material"].as_str().ok_or("Missing material binding.")?,
                    m["channel"].as_str().ok_or("Missing channel binding.")?);
                let _:crate::workbench::MapRequest=serde_json::from_value(m.clone()).map_err(err)?;
                let selected=row["selectedPixels"].as_u64().filter(|n|*n>0).ok_or("Missing mask coverage.")?;
                if !seen.insert(key) || m["sourceSha256"]!=source || m["payloadSha256"]!=original.sha256
                    || row["original"]["sha256"]!=original.sha256 || row["mask"]["sha256"]!=mask.sha256 {
                    return Err("The request has an ambiguous or changed saved texture target.".into());
                }
                targets.push(Target{map:m.clone(),original:original.clone(),mask:mask.clone(),selected});
            }
            Ok(targets)
        })?;
        Ok(Self{id:id.into(),manifest_sha256:record.manifest.sha256.clone(),card,targets,reads})
    }

    pub(super) fn verify_changed_maps(&self,root:&Path,outputs:&Path,proof:&Value)->R<Value>{
        let changes=proof["changedMaps"].as_array().ok_or("No independently audited texture changes.")?;
        if changes.len()!=self.targets.len(){
            return Err("Returned texture changes must match every and only the saved marked maps.".into());
        }
        let mut checked=BTreeSet::new();
        let mut result=Vec::with_capacity(changes.len());
        for (i,change) in changes.iter().enumerate(){
            let row=&change["before"];
            let index=self.targets.iter().position(|t|["material","channel","node","width","height","colorSpace","payloadSha256"]
                .into_iter().all(|k|row[k]==t.map[k]) && change["imageBefore"]==t.map["image"])
                .ok_or("A returned material, channel, map or original pixel binding is not in the saved masked request.")?;
            if !checked.insert(index){return Err("The returned map binding is ambiguous.".into());}
            let target=&self.targets[index];
            let leaf=format!("masked-return-{i:02}.bin");
            let packed=&change["packedBytes"];
            let hash=packed["sha256"].as_str().ok_or("Missing reopened packed map digest.")?;
            if packed["file"]!=leaf || change["after"]["payloadSha256"]!=hash {
                return Err("The exact reopened candidate map did not match the Blender audit.".into());
            }
            let candidate=read_registered(outputs,Path::new(&leaf),packed["bytes"].as_u64().unwrap_or(0),hash,MAX_FILE as u64)?;
            let original=read_registered(root,&target.original.path(&self.card),target.original.bytes,&target.original.sha256,MAX_FILE as u64)?;
            let mask=read_registered(root,&target.mask.path(&self.card),target.mask.bytes,&target.mask.sha256,MAX_FILE as u64)?;
            let dims=|k:&str|target.map[k].as_u64().and_then(|n|u32::try_from(n).ok()).ok_or("Invalid saved mask dimensions.");
            let (selected,changed)=verify_pixels(&original,&mask,&candidate,(dims("width")?,dims("height")?))?;
            if selected!=target.selected{return Err("Decoded mask coverage no longer matches the saved request.".into());}
            result.push(json!({"material":row["material"],"channel":row["channel"],"mapBeforeSha256":target.original.sha256,
                "maskSha256":target.mask.sha256,"mapAfterSha256":hash,"selectedPixels":selected,"changedPixels":changed}));
        }
        self.recheck(root)?;
        Ok(json!({"requestId":self.id,"manifestSha256":self.manifest_sha256,"maps":result,
            "outsideMaskPixelsPreserved":true,"alphaPreserved":true,"visualQualityVerified":false}))
    }

    pub(super) fn recheck(&self,root:&Path)->R<()> {
        self.reads.recheck(root).map_err(|_|"Registered texture request files changed during the return audit.".into())
    }

    pub(super) fn matches_receipt(&self,proof:&Value)->bool {
        let row=&proof["maskedReturn"];
        row["requestId"]==self.id && row["manifestSha256"]==self.manifest_sha256
            && row["outsideMaskPixelsPreserved"]==true && row["alphaPreserved"]==true
            && row["maps"].as_array().is_some_and(|maps|maps.len()==self.targets.len() && self.targets.iter().all(|t|
                maps.iter().filter(|m|m["material"]==t.map["material"] && m["channel"]==t.map["channel"]
                    && m["mapBeforeSha256"]==t.original.sha256 && m["maskSha256"]==t.mask.sha256
                    && m["selectedPixels"]==t.selected && m["changedPixels"].as_u64().is_some_and(|n|(1..=t.selected).contains(&n))
                    && m["mapAfterSha256"].as_str().is_some_and(valid_digest)).count()==1))
    }
}
