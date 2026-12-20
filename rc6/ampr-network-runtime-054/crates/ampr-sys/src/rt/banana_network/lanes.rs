//! BNP2 lanes: the network storage source of the original read chain.
//!
//! A window read bound for the network is a task in Kraken's own pread task
//! table (reactor/pread_pool.rs), with the pool's queueing, priorities and
//! completion. The pack worker queues it and is released (PipelineStep::YieldIo).
//! One lane thread per BNP2 connection takes the highest-priority, oldest task
//! it may take, exactly as a pool thread does; a task with a local replica fd
//! goes to whichever of a pool thread and a lane is free first, so a faster
//! source takes more by itself. No pool thread ever reads the network.
//! The lane reads with the unchanged `read_slot` (BNP2 framing, volume header
//! check, size check, reconnect, retry) straight into the task's buffer.
//!
//! Exactly once: a task is RUNNING under preadMutex once taken; its taker alone
//! completes it (`finish`) or, for a mirrored task whose network read failed,
//! hands it back to the pool threads (`requeue`), which then read it once.
use super::{config, read_slot, SLOTS};
use super::super::reactor::{
    pread_pool_net_finish, pread_pool_net_requeue_local, pread_pool_net_take, pread_pool_net_wake,
    NetTask,
};
use super::super::sync::{Once, SyncCell};
use super::super::{sys, thread_hooks};
use ampr_format::{Error, Result};
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

const LANE_STACK: usize = 64 * 1024;
const MAX_LANES: usize = 8;

static STOP: AtomicBool = AtomicBool::new(false);
static LIVE: AtomicU32 = AtomicU32::new(0);
static START: Once = Once::new();
static THREADS: SyncCell<[*mut c_void; MAX_LANES]> = SyncCell::new([null_mut(); MAX_LANES]);

/// Starts the lane threads once (outside PACK_M: thread creation). False when
/// not one could start (the thread budget): no read may then go to the network.
pub(crate) fn ensure_started(workers: usize) -> bool {
    START.call_once(|| {
        let mut n = 0usize;
        for i in 0..workers.min(MAX_LANES) {
            if !thread_hooks::reserve(i == 0) {
                break;
            }
            let mut t: *mut c_void = null_mut();
            let rc = unsafe {
                thread_hooks::create_counted(
                    &mut t,
                    lane_entry,
                    i as *mut c_void,
                    c"banana_lane".as_ptr(),
                    LANE_STACK,
                )
            };
            if rc != 0 {
                break;
            }
            unsafe { (*THREADS.get())[i] = t };
            n += 1;
        }
        LIVE.store(n as u32, Ordering::Release);
    });
    LIVE.load(Ordering::Acquire) > 0 && !STOP.load(Ordering::Acquire)
}

unsafe extern "C" fn lane_entry(arg: *mut c_void) -> *mut c_void {
    let lane = arg as usize;
    while let Some(task) = pread_pool_net_take(&STOP) {
        let nbyte = task.request.nbyte;
        let started=super::meter::begin(1,task.queuedNs);
        let result=run(lane, &task);
        super::meter::end(1,started,result.is_ok(),nbyte);
        match result {
            Ok(()) => pread_pool_net_finish(task, nbyte as i64),
            // A mirrored task is read by a pool thread from its replica instead.
            Err(_) if task.mirror => pread_pool_net_requeue_local(task),
            Err(_) => pread_pool_net_finish(task, i64::from(sys::SCE_KERNEL_ERROR_EIO)),
        }
    }
    null_mut()
}

/// One read on this lane's own connection, into the task's buffer.
fn run(lane: usize, t: &NetTask) -> Result<()> {
    let cfg = config()?;
    let index = super::super::pack::zstd::zstd_index().ok_or(Error::Invalid)?;
    let r = &t.request;
    let out = unsafe { core::slice::from_raw_parts_mut(r.buf.cast::<u8>(), r.nbyte) };
    let mut name = [0u8; 32];
    let name = ampr_format::zstd::volume_name(u32::from(t.volume), &mut name)?.as_bytes();
    let mut path = [0u8; 4096];
    let mut len = cfg.root_len;
    path[..len].copy_from_slice(&cfg.root[..len]);
    if len != 0 {
        path[len] = b'/';
        len += 1;
    }
    path[len..len + name.len()].copy_from_slice(name);
    len += name.len();
    let slot = SLOTS.get(lane).ok_or(Error::Invalid)?;
    let _g = slot.lock.lock();
    read_slot(
        unsafe { &mut *slot.state.get() },
        cfg,
        &path[..len],
        u32::from(t.volume),
        r.offset as u64,
        out,
        index,
    )
}

/// module_stop, after the pack and reactor workers stopped (nothing in flight).
pub(crate) fn stop() {
    STOP.store(true, Ordering::Release);
    pread_pool_net_wake();
    let n = LIVE.swap(0, Ordering::AcqRel) as usize;
    for i in 0..n.min(MAX_LANES) {
        let t = unsafe { (*THREADS.get())[i] };
        if !t.is_null() {
            let _ = unsafe { crate::rt::reactor::scePthreadJoin(t, null_mut()) };
        }
    }
}
