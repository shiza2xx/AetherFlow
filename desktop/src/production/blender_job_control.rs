//! Cancellation and publication fence for one explicitly confirmed export.
use std::sync::{Arc,atomic::{AtomicBool,AtomicU8,Ordering::{Acquire,AcqRel}}};

const STARTING:u8=0;
const RUNNING:u8=1;
const CANCEL_REQUESTED:u8=2;
const PUBLISHING:u8=3;
const FINISHED:u8=4;
const CANCELLED:u8=5;
pub(crate) const CANCEL_ERROR:&str="The Blender export was cancelled before publishing.";

#[derive(Clone,Default,Debug)]
pub(crate) struct ExportControl(Arc<Control>);

#[derive(Default,Debug)]
struct Control { phase:AtomicU8, observed:AtomicBool }

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) enum CancelRequest { Requested, AlreadyRequested, TooLate }

impl ExportControl {
    fn advance(&self,from:u8,to:u8,wrong:&str)->Result<(),String>{
        self.0.phase.compare_exchange(from,to,AcqRel,Acquire).map(|_|())
            .map_err(|state|if state==CANCEL_REQUESTED{CANCEL_ERROR.into()}else{wrong.into()})
    }

    pub(crate) fn start(&self)->Result<(),String>{
        self.advance(STARTING,RUNNING,"This export worker has already started or closed.")
    }

    pub(crate) fn request_cancel(&self)->CancelRequest{
        loop{
            let stage=self.0.phase.load(Acquire);
            match stage{
                STARTING|RUNNING if self.0.phase.compare_exchange(stage,CANCEL_REQUESTED,AcqRel,Acquire).is_ok()
                   =>return CancelRequest::Requested,
                STARTING|RUNNING=>continue,
                CANCEL_REQUESTED=>return CancelRequest::AlreadyRequested,
                _=>return CancelRequest::TooLate,
            }
        }
    }

    pub(crate) fn check(&self)->Result<(),String>{
        if self.0.phase.load(Acquire)==CANCEL_REQUESTED{Err(CANCEL_ERROR.into())}else{Ok(())}
    }

    pub(crate) fn same(&self, other:&Self)->bool{Arc::ptr_eq(&self.0,&other.0)}

    pub(crate) fn observed_real_child(&self){self.0.observed.store(true,std::sync::atomic::Ordering::Release);}
    pub(crate) fn can_offer_live_cancel(&self)->bool{
        self.0.observed.load(Acquire) && self.0.phase.load(Acquire)==RUNNING
    }

    pub(crate) fn can_request(&self)->bool{
        matches!(self.0.phase.load(Acquire),STARTING|RUNNING)
    }

    /// This must be the last gate before atomic package publication.
    pub(crate) fn begin_publish(&self)->Result<(),String>{
        self.advance(RUNNING,PUBLISHING,"This export worker cannot publish another package.")
    }

    /// Only the worker calls this after reaping its child and dropping scratch.
    pub(crate) fn finish(&self)->bool{
        loop{
            let stage=self.0.phase.load(Acquire);
            match stage{
                FINISHED=>return false,
                CANCELLED=>return true,
                _=>{
                    let end=if stage==CANCEL_REQUESTED{CANCELLED}else{FINISHED};
                    if self.0.phase.compare_exchange(stage,end,AcqRel,Acquire).is_ok(){return end==CANCELLED;}
                }
            }
        }
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    use std::sync::{Arc,Barrier};

    #[test]
    fn cancelling_native_export_and_publishing_are_mutually_exclusive(){
        for _ in 0..64{
            let gate=ExportControl::default();
            gate.start().unwrap();
            let sync=Arc::new(Barrier::new(2));
            let second=sync.clone();
            let caller=gate.clone();
            let c=std::thread::spawn(move||{second.wait();caller.request_cancel()});
            sync.wait();
            let publishing=gate.begin_publish().is_ok();
            let ack=c.join().unwrap();
            assert_eq!(publishing,ack==CancelRequest::TooLate);
            assert_eq!(gate.finish(),!publishing);
            assert_eq!(gate.request_cancel(),CancelRequest::TooLate);
        }
    }

    #[test]
    fn cancelling_queued_export_is_terminal_only_when_worker_retires(){
        let gate=ExportControl::default();
        let other=ExportControl::default();
        assert_eq!(gate.request_cancel(),CancelRequest::Requested);
        assert_eq!(gate.request_cancel(),CancelRequest::AlreadyRequested);
        assert_eq!(gate.start().unwrap_err(),CANCEL_ERROR);
        assert!(!gate.can_request());
        assert!(other.can_request());
        assert!(gate.finish());
        assert_eq!(gate.request_cancel(),CancelRequest::TooLate);
        assert!(!other.finish());
        assert!(other.begin_publish().is_err());
    }
}
