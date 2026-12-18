use crate::{native_update_manifest::Verified, native_update_windows as updater, button, div, small, title, Div, Context, Studio};
use gpui::prelude::*;
use std::sync::{Arc, atomic::{AtomicBool, Ordering}};

#[derive(Default)]
pub(crate) struct State {
    message: String,
    offer: Option<Verified>,
    ready: bool,
    busy: Option<Arc<AtomicBool>>,
    installing: bool,
}

impl Studio {
    pub(crate) fn check_native_update(&mut self, cx: &mut Context<Self>) {
        if self.native_updates.busy.is_some() || self.native_updates.installing { return; }
        let cancel = Arc::new(AtomicBool::new(false));
        let worker = cancel.clone();
        self.native_updates.offer=None;
        self.native_updates.ready=false;
        self.native_updates.message="Checking the native GitHub release feed…".into();
        self.native_updates.busy=Some(cancel.clone());
        cx.notify();
        let task=cx.background_executor().spawn(async move { updater::check(&worker) });
        cx.spawn(async move |entity,cx| {
            let result=task.await;
            let _=entity.update(cx, |studio,cx| {
                let updates=&mut studio.native_updates;
                if !updates.busy.as_ref().is_some_and(|a| Arc::ptr_eq(a,&cancel)) {return;}
                updates.busy=None;
                updates.message=match result {
                    _ if cancel.load(Ordering::Acquire) => "Check cancelled.".into(),
                    Ok(None) => "No newer signed native update is available.".into(),
                    Ok(Some(offer)) => {
                        let label=format!("Verified native update {} is available.",offer.version);
                        updates.offer=Some(offer);
                        label
                    },
                    Err(error) => error,
                };
                cx.notify();
            });
        }).detach();
    }

    fn download_native_update(&mut self, cx: &mut Context<Self>) {
        if self.native_updates.busy.is_some() || self.native_updates.ready {return;}
        let Some(offer)=self.native_updates.offer.clone() else{return};
        let cancel=Arc::new(AtomicBool::new(false));
        let worker=cancel.clone();
        self.native_updates.busy=Some(cancel.clone());
        self.native_updates.message="Downloading and verifying the signed installer…".into();
        cx.notify();
        let task=cx.background_executor().spawn(async move {
            updater::download(&offer,&updater::stage_root()?,&worker)
        });
        cx.spawn(async move |entity,cx| {
            let result=task.await;
            let _=entity.update(cx, |studio,cx| {
                let updates=&mut studio.native_updates;
                if !updates.busy.as_ref().is_some_and(|a| Arc::ptr_eq(a,&cancel)) {return;}
                updates.busy=None;
                updates.ready=result.is_ok() && !cancel.load(Ordering::Acquire);
                updates.message=match result {
                    _ if cancel.load(Ordering::Acquire) => "Download cancelled.".into(),
                    Ok(()) => "Installer downloaded and verified.".into(),
                    Err(error) => error,
                };
                cx.notify();
            });
        }).detach();
    }

    fn open_native_maintenance(&mut self, cx: &mut Context<Self>) {
        if self.native_updates.busy.is_some() || !self.native_updates.ready {return;}
        let result = std::env::current_exe().and_then(|exe| {
            std::process::Command::new(exe).arg("--updates-only").spawn()
        });
        self.native_updates.message= match result {
            Ok(_) => "Save and close this workspace before installing from the update window.".into(),
            Err(_) => "Could not open the workspace-free update window.".into(),
        };
        cx.notify();
    }

    fn apply_native_update(&mut self,cx:&mut Context<Self>) {
        if !self.updates_only || self.project.is_some() || self.catalog_root.is_some()
            || self.import_busy || self.chat.busy() || self.native_updates.installing
            || self.native_updates.busy.is_some() || !self.native_updates.ready {return;}
        let Some(offer)=self.native_updates.offer.clone() else{return};
        self.native_updates.installing=true;
        self.native_updates.message="Verifying the installer before opening it…".into();
        cx.notify();
        let task=cx.background_executor().spawn(async move {
            updater::launch(&offer,&updater::stage_root()?)
        });
        cx.spawn(async move |entity,cx|{
            let result=task.await;
            let _=entity.update(cx,|studio,cx|{
                studio.native_updates.installing=false;
                match result {
                    Ok(()) => cx.quit(),
                    Err(error) => {studio.native_updates.message=error; cx.notify();}
                }
            });
        }).detach();
    }

    pub(crate) fn update_controls(&self,cx:&mut Context<Self>)->Div {
        let state=&self.native_updates;
        let mut block=div().flex().flex_col().gap_2().child(title("Native updates"));
        if updater::installed_version().is_none() {
            return block.child(small("Updates are disabled in development builds."));
        }
        if self.updates_only {
            block=block.child(small("Save your work and close other AetherFlow windows before installing. Nothing installs automatically."));
        }
        block=block.child(small(state.message.clone()));
        if state.installing {return block;}
        if state.busy.is_some() {
            return block.child(button("native-update-cancel","Cancel",false,cx,|s,cx|{
                if let Some(cancel)=&s.native_updates.busy {cancel.store(true,Ordering::Release);}
                s.native_updates.message="Cancelling…".into();
                cx.notify();
            }));
        }
        block=block.child(button("native-update-check","Check GitHub for updates",false,cx,|s,cx|s.check_native_update(cx)));
        if state.offer.is_some() && !state.ready {
            block=block.child(button("native-update-download","Download signed installer",true,cx,|s,cx|s.download_native_update(cx)));
        } else if state.ready {
            block=if self.updates_only {
                block.child(button("native-update-install","Open installer and close update window",true,cx,|s,cx|s.apply_native_update(cx)))
            } else {
                block.child(button("native-update-maintenance","Open update window",true,cx,|s,cx|s.open_native_maintenance(cx)))
            };
        }
        block
    }
}
