use core::sync::atomic::{AtomicU32,Ordering};
pub(super) struct Routes { lan:AtomicU32, usb:AtomicU32 }
pub(super) struct Ticket<'a> { routes:&'a Routes, pub(super) local:bool }
impl Routes {
    pub(super) const fn new()->Self{Self{lan:AtomicU32::new(0),usb:AtomicU32::new(0)}}
    pub(super) fn take(&self, healthy:bool)->Ticket<'_>{
        // Keep the first two concurrent windows on LAN. Never wait for USB.
        let local=healthy && self.lan.load(Ordering::Acquire)>=2 &&
            self.usb.compare_exchange(0,1,Ordering::AcqRel,Ordering::Relaxed).is_ok();
        if !local {self.lan.fetch_add(1,Ordering::AcqRel);}
        Ticket{routes:self,local}
    }
}
impl Drop for Ticket<'_>{
    fn drop(&mut self){
        if self.local{self.routes.usb.store(0,Ordering::Release)}
        else{self.routes.lan.fetch_sub(1,Ordering::AcqRel);}
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn route_priority_and_release(){
        let r=Routes::new();
        let a=r.take(true);let b=r.take(true);
        assert!(!a.local&&!b.local);
        let c=r.take(true);assert!(c.local);
        assert!(!r.take(true).local);
        drop(c);assert!(!r.take(false).local);assert!(r.take(true).local);
        drop(a);drop(b);assert!(!r.take(true).local);
    }
    #[test] fn one_usb_at_a_time(){
        let r=Routes::new();let _a=r.take(true);let _b=r.take(true);
        let n=AtomicU32::new(0);
        std::thread::scope(|s|{for _ in 0..8{s.spawn(||{
            for _ in 0..1000{let t=r.take(true);if t.local{
                assert_eq!(n.fetch_add(1,Ordering::SeqCst),0);
                assert_eq!(n.fetch_sub(1,Ordering::SeqCst),1);
            }}
        });}});
    }
}
