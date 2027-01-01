//! Pipeline window AIO: one exact-size native read per window and its
//! completion, and pack fd release.

use super::*;

unsafe fn clear_native_submitted(pipeline: &mut ReadPipelineContext) {
    unsafe { AtomicBool::from_ptr(&mut pipeline.native_submitted) }.store(false, Ordering::Release);
}

#[inline]
unsafe fn set_error_out(error_out: *mut c_int, error: c_int) {
    if !error_out.is_null() {
        *error_out = error;
    }
}

pub(crate) unsafe fn release_pack_fd(pack_id: u16) {
    let state = pack_state();
    let wake_workers = {
        let _lock = PACK_M.lock();
        unsafe { release_pack_fd_locked(state, pack_id) }
    };
    if wake_workers {
        QUEUE_CV.notify_all();
    }
}

/// The unpin of `release_pack_fd`; returns whether fd waiters need a
/// QUEUE_CV wake (sent by the caller after PACK_M). PACK_M held.
pub(crate) unsafe fn release_pack_fd_locked(state: *mut PackState, pack_id: u16) -> bool {
    if pack_id as u32 >= pack_volume_count(state) {
        return false;
    }
    let mut wake_workers = false;
    let handle = &mut (*state).pack_handles[pack_id as usize];
    if handle.pins != 0 {
        handle.pins -= 1;
        // Only the last unpin can unblock an open (a stale fd closes, an
        // fd becomes an eviction victim, leases.rs `acquire_pack_fd`).
        // Bumping on every unpin ended an idle worker's spin
        // (worker.rs `idle_spin`) once per disk read for nothing.
        if handle.pins == 0 || (*state).fd_waiter_count != 0 {
            PACK_FD_PROGRESS_EPOCH.fetch_add(1, Ordering::Release);
        }
        wake_workers = wake_fd_waiters_locked(state);
    }
    (*state).pack_handles[pack_id as usize].last_use = (*state).tick;
    (*state).tick += 1;
    wake_workers
}

pub(crate) unsafe fn pipeline_window_contains(
    pipeline: &ReadPipelineContext,
    chunk: &AmprPackChunkView,
) -> bool {
    if !pipeline.io_window_valid || pipeline.io_window_pack_id != chunk.pack_id {
        return false;
    }
    let mut chunk_end = 0u64;
    let mut window_end = 0u64;
    checked_add_u64(chunk.offset, chunk.stored_size as u64, &mut chunk_end)
        && checked_add_u64(
            pipeline.io_window_offset,
            pipeline.io_window_size as u64,
            &mut window_end,
        )
        && chunk.offset >= pipeline.io_window_offset
        && chunk_end <= window_end
}

pub(crate) unsafe fn ensure_pipeline_io_scratch(pipeline: &mut ReadPipelineContext) -> bool {
    unsafe { reserve_window(pipeline, PACK_PIPELINE_IO_BYTES) }
}

pub(crate) unsafe fn reserve_window(pipeline: &mut ReadPipelineContext, bytes: usize) -> bool {
    if !pipeline.io_scratch.is_null() {
        return pipeline.io_scratch_size >= bytes;
    }
    // The worker start (worker.rs `ensure_workers_locked`) gives every
    // pipeline its window, so this is a defensive check: refused, the
    // read fails ENOMEM.
    let (scratch, actual) = crate::rt::index_memory::buffer_alloc(
        bytes,
        c"apr.pack.pipeline.io-window".as_ptr(),
    );
    if scratch.is_null() {
        return false;
    }
    pipeline.io_scratch = scratch;
    pipeline.io_scratch_size = actual;
    true
}

// ---- exact-size chunk reads ----
//
// Every chunk is read as its stored bytes only (virtual_read.rs
// `prepare_exact_task_window`), into the pipeline io scratch. The
// decoded-chunk cache is unaffected (acquired before the window).

/// One native read of exactly `range` (any byte offset and length, no page
/// alignment; the pack fd has no direct I/O) into the pipeline io scratch:
/// pins the pack fd and sets up the request the worker queues to the pread
/// pool, or to the reactor when the pool refuses it (worker.rs).
/// finish_pipeline_window_aio binds the scratch as the window
/// [range.offset, + range.length).
pub(crate) unsafe fn prepare_exact_window_aio(
    range: &PipelineIoRange,
    pipeline: &mut ReadPipelineContext,
    _usb: bool,
    error_out: *mut c_int,
) -> PipelineStep {
    unsafe {
        set_error_out(error_out, 0);
        if range.length == 0 || range.length as usize > PACK_PIPELINE_IO_BYTES {
            set_error_out(error_out, SCE_KERNEL_ERROR_EINVAL);
            return PipelineStep::Failed;
        }
        pipeline.io_window_valid = false;
        pipeline.io_window_data = null();
        pipeline.io_range = *range;
        if (pipeline.io_scratch.is_null() && !ensure_pipeline_io_scratch(pipeline))
            || range.length as usize > pipeline.io_scratch_size
        {
            pipeline.io_range = PipelineIoRange::EMPTY;
            set_error_out(error_out, SCE_KERNEL_ERROR_ENOMEM);
            return PipelineStep::Failed;
        }
        // Network-only SPRX: use the same validated chunk range and existing
        // worker continuation, not a fake file descriptor or native AIO.
        #[cfg(all(not(test), target_os = "freebsd"))]
        if zstd_mode() {
            let dst = core::slice::from_raw_parts_mut(pipeline.io_scratch, range.length as usize);
            let started = stats::now();
            if _usb {
                arm_dual_window(pipeline, range.length);
                return PipelineStep::YieldIo;
            }
            let result = single_read(range.pack_id, range.offset, dst);
            if result.is_err() {
                pipeline.io_range = PipelineIoRange::EMPTY;
                set_error_out(error_out, SCE_KERNEL_ERROR_EIO);
                return PipelineStep::Failed;
            }
            pipeline.io_window_offset = range.offset;
            pipeline.io_window_size = range.length;
            pipeline.io_window_pack_id = range.pack_id;
            pipeline.io_window_valid = true;
            pipeline.io_window_data = pipeline.io_scratch;
            pipeline.io_range = PipelineIoRange::EMPTY;
            stats::add(stats::Stat::PackDiskReads, 1);
            stats::add(stats::Stat::PackDiskBytes, range.length as u64);
            let _elapsed = stats::since(started);
            return PipelineStep::Complete;
        }
        pipeline.fd_wait_epoch = PACK_FD_PROGRESS_EPOCH.load(Ordering::Acquire);
        pipeline.fd_budget_wait_epoch = ampr_index_fd_open_budget_progress_generation();
        // The payload range comes back from the pin's own PACK_M section:
        // a pinned handle is never closed or reset, so it stays valid.
        let (fd, payload) = acquire_pack_fd(range.pack_id);
        if fd < 0 {
            pipeline.io_range = PipelineIoRange::EMPTY;
            if fd == SCE_KERNEL_ERROR_EAGAIN {
                return PipelineStep::YieldFd;
            }
            set_error_out(error_out, fd);
            return PipelineStep::Failed;
        }
        // zstd: [payload_begin, payload_end) is [0, volume size).
        let mut end = 0u64;
        let in_range = checked_add_u64(range.offset, range.length as u64, &mut end)
            && range.offset >= payload.0
            && end <= payload.1;
        if !in_range {
            release_pack_fd(range.pack_id);
            pipeline.io_range = PipelineIoRange::EMPTY;
            set_error_out(error_out, SCE_KERNEL_ERROR_EIO);
            return PipelineStep::Failed;
        }

        pipeline.pack_fd = fd;
        pipeline.native_result = SceKernelAioResult::EMPTY;
        pipeline.native_request.offset = range.offset as off_t;
        pipeline.native_request.nbyte = range.length as usize;
        pipeline.native_request.buf = pipeline.io_scratch as *mut c_void;
        pipeline.native_request.result = &mut pipeline.native_result;
        pipeline.native_request.fd = fd;
        pipeline.native_io_error = 0;
        pipeline.native_completion_ready = false;
        clear_native_submitted(pipeline);
        PipelineStep::YieldIo
    }
}

unsafe fn reset_native_wait(pipeline: &mut ReadPipelineContext) {
    pipeline.cache_wait_epoch = 0;
    pipeline.cache_wait_bucket = 0;
    pipeline.fd_wait_epoch = 0;
    pipeline.fd_budget_wait_epoch = 0;
    pipeline.native_io_error = 0;
    pipeline.native_completion_ready = false;
    unsafe { clear_native_submitted(pipeline) };
}

/// Single mode's read: SSD block map first, else LAN, observed like the Dual
/// lanes. With SSD assist and telemetry off it is `read_zstd` and three loads.
#[cfg(all(not(test), target_os = "freebsd"))]
fn single_read(pack_id: u16, offset: u64, dst: &mut [u8]) -> ampr_format::Result<()> {
    use super::super::banana_network as net;
    super::worker::dual_readers::ensure_control();
    let observed = net::TELEMETRY.enabled.load(Ordering::Relaxed);
    let deep = net::dual_config().telemetry == 2;
    let started = if observed || deep { super::super::sys::monotonic_ns() } else { 0 };
    let local = net::ssd::read(pack_id, offset, dst);
    let mut io_started = started;
    let result = if local {
        Ok(())
    } else {
        if observed {
            io_started = super::super::sys::monotonic_ns();
        }
        super::super::banana_network::read_zstd(pack_id, offset, dst)
    };
    let finished = if observed { super::super::sys::monotonic_ns() } else { 0 };
    if observed {
        net::telemetry::record_single_wait(started, finished);
    }
    if deep && !local {
        net::sample(started, false, dst.len(), result.is_ok());
    }
    if observed {
        let source = if local { net::telemetry::SOURCE_SSD } else { net::telemetry::SOURCE_LAN };
        net::telemetry_record_at(
            pack_id, offset, dst.len(), io_started, finished,
            source, result.is_ok(), 0, net::telemetry::DispatchTiming::UNKNOWN,
        );
    }
    result
}

/// Hands a validated window to the Dual readers. finish_pipeline_window_aio
/// checks the result against `native_request.nbyte`, so it must be set here.
pub(crate) fn arm_dual_window(pipeline: &mut ReadPipelineContext, length: u32) {
    pipeline.native_request = SceKernelAioRWRequest::EMPTY;
    pipeline.native_request.nbyte = length as usize;
    pipeline.native_result = SceKernelAioResult::EMPTY;
    pipeline.native_io_error = 0;
    pipeline.native_completion_ready = false;
    pipeline.dual_claim = 1;
}

/// The finished read's error: a failed or short read, else 0.
fn window_read_error(pipeline: &ReadPipelineContext) -> c_int {
    let return_value = pipeline.native_result.return_value;
    if pipeline.native_io_error != 0 {
        pipeline.native_io_error
    } else if return_value == pipeline.native_request.nbyte as i64 {
        0
    } else if return_value < 0 {
        return_value as c_int
    } else {
        SCE_KERNEL_ERROR_EIO
    }
}

/// Completes the window read: a short read is EIO, and the scratch becomes
/// the window. The read ends at a chunk end, inside the volume, so it
/// needs no volume-end completion.
pub(crate) unsafe fn finish_pipeline_window_aio(pipeline: &mut ReadPipelineContext) -> c_int {
    unsafe {
        let mut error = window_read_error(pipeline);
        let range = pipeline.io_range;
        if pipeline.pack_fd >= 0 {
            // A stale-fd error becomes EAGAIN once: the job retries on a
            // reopened fd (leases.rs).
            let read_error = error;
            let read_ran =
                AtomicBool::from_ptr(&mut pipeline.native_submitted).load(Ordering::Acquire);
            error =
                release_pack_fd_after_read(range.pack_id, pipeline.pack_fd, read_error, read_ran);
            pipeline.fd_reopen_retry =
                pack_fd_error_wants_reopen(read_error) && error == SCE_KERNEL_ERROR_EAGAIN;
            pipeline.pack_fd = -1;
        }
        pipeline.native_request = SceKernelAioRWRequest::EMPTY;
        pipeline.native_result = SceKernelAioResult::EMPTY;
        reset_native_wait(pipeline);
        if error != 0 {
            pipeline.io_window_data = null();
            pipeline.io_range = PipelineIoRange::EMPTY;
            return error;
        }
        pipeline.io_window_offset = range.offset;
        pipeline.io_window_size = range.length;
        pipeline.io_window_pack_id = range.pack_id;
        pipeline.io_window_valid = true;
        pipeline.io_window_data = pipeline.io_scratch;
        pipeline.io_range = PipelineIoRange::EMPTY;
        0
    }
}

#[cfg(test)]
mod dual_window_tests {
    use super::*;

    /// Arms a Dual window, completes it with `result` as a reader would and
    /// applies the check the resumed worker makes in finish_pipeline_window_aio.
    fn read(result: i64) -> c_int {
        let layout = std::alloc::Layout::new::<PackState>();
        unsafe {
            let state = std::alloc::alloc_zeroed(layout).cast::<PackState>();
            assert!(!state.is_null());
            for lists in [&mut (*state).queue_head, &mut (*state).queue_tail,
                          &mut (*state).retained_head, &mut (*state).retained_tail] {
                *lists = [[INVALID_INDEX; PACK_WORK_CLASS_COUNT]; 3];
            }
            (*state).pipeline_capacity = 1;
            let p = &mut (*state).pipelines[0];
            p.active = true;
            p.owner = 0;
            p.pack_fd = -1;
            p.io_range = PipelineIoRange::EMPTY;
            p.io_range.length = 4096;
            arm_dual_window(p, 4096);
            p.dual_claim = 2;
            p.native_accepted = true;
            (*state).virtual_aio[0].pipeline_index = 0;
            (*state).virtual_aio[0].phase = VirtualAioPhase::IoQueued;
            assert!(super::super::fd_read::complete_dual_window_locked(state, 0, 0, 2, result));
            let p = &mut (*state).pipelines[0];
            assert!(p.native_completion_ready && p.dual_claim == 0);
            let error = window_read_error(p);
            std::alloc::dealloc(state.cast(), layout);
            error
        }
    }

    #[test]
    fn successful_dual_window_is_accepted() {
        assert_eq!(read(4096), 0);
    }

    #[test]
    fn short_dual_window_is_eio() {
        assert_eq!(read(4095), SCE_KERNEL_ERROR_EIO);
    }

    #[test]
    fn failed_dual_window_keeps_its_error() {
        let e = SCE_KERNEL_ERROR_EINVAL;
        assert_eq!(read(e as i64), e);
    }
}
