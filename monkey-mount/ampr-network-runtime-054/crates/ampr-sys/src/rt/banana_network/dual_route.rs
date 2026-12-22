use core::sync::atomic::{AtomicU32,Ordering};
pub(super) struct Routes { lan:AtomicU32, usb:AtomicU32 }
pub(super) struct Ticket<'a> { routes:&'a Routes, pub(super) local:bool }
impl Routes {
    pub(super) const fn new()->Self{Self{lan:AtomicU32::new(0),usb:AtomicU32::new(0)}}
    pub(super) fn take(&self, healthy:bool)->Ticket<'_>{
        // USB admission is independent of LAN activity.
        let local=healthy &&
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
mod tests {
    use super::*;

    #[test]
    fn usb_does_not_require_lan_activity() {
        let r = Routes::new();
        assert!(r.take(true).local);
    }

    #[test]
    fn occupied_usb_does_not_block_lan() {
        let r = Routes::new();
        let usb = r.take(true);
        assert!(usb.local);
        let lan = r.take(true);
        assert!(!lan.local);
        drop(usb);
        assert!(r.take(true).local);
    }

    #[test]
    fn unhealthy_usb_uses_lan() {
        let r = Routes::new();
        assert!(!r.take(false).local);
    }

    #[test]
    fn one_usb_at_a_time() {
        let r = Routes::new();
        let n = AtomicU32::new(0);

        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..20000 {
                        let t = r.take(true);
                        if t.local {
                            assert_eq!(
                                n.fetch_add(1, Ordering::SeqCst), 0
                            );
                            assert_eq!(
                                n.fetch_sub(1, Ordering::SeqCst), 1
                            );
                        }
                    }
                });
            }
        });

        assert_eq!(r.lan.load(Ordering::Acquire), 0);
        assert_eq!(r.usb.load(Ordering::Acquire), 0);
    }
}
