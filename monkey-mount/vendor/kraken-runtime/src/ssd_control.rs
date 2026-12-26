//! Offline SSD preparation over CONTROL only.
//!
//! The Rust server selects blocks. The physical cache owns the
//! local file lock. The caller supplies the lifecycle permission.
//! This module does not activate preparation automatically.

use crate::ssd_control_wire as cw;
use crate::ssd_prepare::{Cache, VerifiedReplica};

use std::{
    io::{self, Read, Write},
    net::{SocketAddrV4, TcpStream},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CONTROL_PORT: u16 = 18775;
const HEARTBEAT: Duration = Duration::from_secs(1);
const MAX_REPORT_AGE: Duration = Duration::from_secs(4);
const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);

fn error(message: &str) -> io::Error {
    io::Error::other(message)
}

fn check(allowed: &dyn Fn() -> bool) -> io::Result<()> {
    if allowed() {
        Ok(())
    } else {
        Err(error("SSD preparation cancelled"))
    }
}

static LAST_SESSION: AtomicU64 = AtomicU64::new(0);

fn session_id() -> io::Result<u64> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;

    let now = u64::try_from(now.as_nanos())
        .map_err(io::Error::other)?;

    LAST_SESSION
        .fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |old| Some(now.max(old.checked_add(1)?)),
        )
        .map_err(|_| error("Preparation session exhausted"))?;

    // Use a unique reserved value even if multiple callers create
    // sessions concurrently.
    LAST_SESSION
        .fetch_update(
            Ordering::AcqRel,
            Ordering::Acquire,
            |old| old.checked_add(1),
        )
        .map_err(|_| error("Preparation session exhausted"))
        .and_then(|old| {
            old.checked_add(1)
                .ok_or_else(|| error("Preparation session exhausted"))
        })
}

trait Exchange {
    fn request(&mut self, op: u32, body: &[u8])
        -> io::Result<Vec<u8>>;
}

struct TcpControl {
    io: TcpStream,
    id: u32,
    poisoned: bool,
}

impl TcpControl {
    fn connect(endpoint: SocketAddrV4) -> io::Result<Self> {
        let ip = *endpoint.ip();

        if !ip.is_private()
            && !ip.is_link_local()
            && !(cfg!(test) && ip.is_loopback())
        {
            return Err(error("Invalid private CONTROL endpoint"));
        }

        let address = SocketAddrV4::new(ip, CONTROL_PORT);

        let io = TcpStream::connect_timeout(
            &address.into(),
            SOCKET_TIMEOUT,
        )?;

        io.set_read_timeout(Some(SOCKET_TIMEOUT))?;
        io.set_write_timeout(Some(SOCKET_TIMEOUT))?;
        io.set_nodelay(true)?;

        Ok(Self {
            io,
            id: 0,
            poisoned: false,
        })
    }
}

impl Exchange for TcpControl {
    fn request(
        &mut self,
        op: u32,
        body: &[u8],
    ) -> io::Result<Vec<u8>> {
        if self.poisoned
            || !matches!(
                op,
                cw::OP_CONTROL_SYNC
                    | cw::OP_SSD_INVENTORY
                    | cw::OP_SSD_BUILD
            )
            || body.is_empty()
            || body.len() > cw::MAX_BODY
        {
            return Err(error("Invalid CONTROL exchange"));
        }

        self.id = self.id.checked_add(1)
            .ok_or_else(|| error("CONTROL request ID exhausted"))?;

        let mut header = [0u8; 28];

        header[..4].copy_from_slice(b"BNP2");
        header[4..8].copy_from_slice(&op.to_be_bytes());
        header[8..12].copy_from_slice(&self.id.to_be_bytes());

        header[20..24].copy_from_slice(
            &(body.len() as u32).to_be_bytes(),
        );

        // No connection reuse after incomplete framing.
        self.poisoned = true;

        self.io.write_all(&header)?;
        self.io.write_all(body)?;

        let mut response = [0u8; 24];
        self.io.read_exact(&mut response)?;

        let size = u32::from_be_bytes(
            response[20..24].try_into().unwrap(),
        ) as usize;

        if &response[..4] != b"BNP2"
            || response[8..12] != self.id.to_be_bytes()
            || size > cw::MAX_BODY
        {
            return Err(error("Invalid BNP2 CONTROL response"));
        }

        let mut output = vec![0; size];

        self.io.read_exact(&mut output)?;

        // A complete explicit refusal does not corrupt framing.
        self.poisoned = false;

        let status = u32::from_be_bytes(
            response[4..8].try_into().unwrap(),
        );

        if status != 0 {
            return Err(io::Error::other(
                format!("CONTROL refused OP{op}, status={status}"),
            ));
        }

        if response[12..20] != [0; 8] {
            return Err(error("Unexpected CONTROL response value"));
        }

        Ok(output)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Bounds {
    pub(crate) min_mib: u32,
    pub(crate) target_mib: u32,
    pub(crate) max_mib: u32,
}

impl Bounds {
    fn valid(self) -> bool {
        self.target_mib > 0
            && self.min_mib <= self.target_mib
            && self.target_mib <= self.max_mib
            && self.max_mib <= cw::INVENTORY_MAX_BLOCKS / 4
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PreparationReport {
    pub(crate) desired: u32,
    pub(crate) missing_before: u32,
    pub(crate) copied: u32,
    pub(crate) used_blocks: u32,
    pub(crate) room_blocks: Option<u32>,
    pub(crate) inventory_synced: bool,
}

trait Storage {
    fn used(&self) -> u32;
    fn free(&self) -> Option<u64>;

    fn inventory(
        &self,
        start: u32,
        total: u32,
        out: &mut [u8],
    ) -> Option<usize>;

    fn copy(
        &mut self,
        volume: u16,
        block: u32,
        slot: u32,
        target_mib: u32,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()>;
}

struct Physical<'a> {
    cache: Cache,
    source: &'a VerifiedReplica,
    published: &'a dyn Fn(),
}

impl Storage for Physical<'_> {
    fn used(&self) -> u32 {
        self.cache.used_blocks()
    }

    fn free(&self) -> Option<u64> {
        self.cache.free_bytes()
    }

    fn inventory(
        &self,
        start: u32,
        total: u32,
        out: &mut [u8],
    ) -> Option<usize> {
        self.cache.inventory_page(start, total, out)
    }

    fn copy(
        &mut self,
        volume: u16,
        block: u32,
        slot: u32,
        target_mib: u32,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        self.cache.append(
            self.source,
            volume,
            block,
            slot,
            target_mib,
            allowed,
        )?;

        // Only a verified, synced physical record advances progress.
        (self.published)();

        Ok(())
    }
}

#[derive(Clone, Copy, Debug)]
struct Ticket {
    id: u64,
    total: u32,
    base: u32,
    target: u32,
    deadline: Instant,
}

impl Ticket {
    fn live(&self) -> bool {
        Instant::now() < self.deadline
    }

    fn matches(
        &self,
        reply: &cw::BuildReply<'_>,
        action: u8,
    ) -> bool {
        reply.action == action
            && reply.ticket == self.id
            && reply.total == self.total
            && reply.base_used == self.base
            && reply.target_mib == self.target
    }

    fn deadline(
        sent: Instant,
        lease_ms: u32,
    ) -> io::Result<Instant> {
        if lease_ms == 0 || lease_ms > cw::MAX_LEASE_MS {
            return Err(error("Invalid preparation lease"));
        }

        sent.checked_add(Duration::from_millis(
            u64::from(lease_ms),
        )).ok_or_else(|| error("Lease deadline overflow"))
    }
}

struct Client<'a, X> {
    transport: X,
    archive: [u8; 16],
    root: &'a [u8],
    session: u64,
    sequence: u64,
    bounds: Bounds,
    last_sync: Option<Instant>,
}

impl<X: Exchange> Client<'_, X> {
    fn heartbeat(
        &mut self,
        disk: &impl Storage,
        done: u32,
        total: u32,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        check(allowed)?;

        let sequence = self.sequence.checked_add(1)
            .ok_or_else(|| error("CONTROL sequence exhausted"))?;

        let request = cw::SyncRequest {
            archive: self.archive,
            session: self.session,
            sequence,
            ack_id: 0,
            ack_state: cw::ACK_NONE,
            active_mode: cw::MODE_PREPARATION,
            usb_state: cw::USB_PREPARATION,
            learning_mode: 0,
            used_blocks: disk.used(),
            min_mib: self.bounds.min_mib,
            target_mib: self.bounds.target_mib,
            max_mib: self.bounds.max_mib,
            free_bytes: disk.free().unwrap_or(cw::UNKNOWN_U64),
            build_done: done,
            build_total: total,
            root: self.root,
        };

        let mut bytes = [0; cw::MAX_BODY];

        let n = request.encode(&mut bytes)
            .ok_or_else(|| error("Invalid preparation status"))?;

        let sent = Instant::now();

        let body = self.transport.request(
            cw::OP_CONTROL_SYNC,
            &bytes[..n],
        )?;

        let reply = cw::decode_reply(&body)
            .ok_or_else(|| error("Invalid preparation heartbeat reply"))?;

        if reply.session != self.session
            || reply.sequence != sequence
            || reply.command != cw::CMD_NONE
            || sent.elapsed() >= MAX_REPORT_AGE
        {
            return Err(error("Unexpected preparation heartbeat reply"));
        }

        self.sequence = sequence;
        self.last_sync = Some(sent);

        check(allowed)
    }

    fn upload_inventory(
        &mut self,
        disk: &impl Storage,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let total = disk.used();

        if total > cw::INVENTORY_MAX_BLOCKS {
            return Err(error("Inventory too large"));
        }

        let mut cursor = cw::InventoryCursor::default();
        let mut rows = [0; cw::INVENTORY_ROWS * cw::INVENTORY_RECORD];
        let mut body = [0; cw::MAX_BODY];

        loop {
            self.heartbeat(disk, 0, 0, allowed)?;

            if disk.used() != total {
                return Err(error("Inventory changed during upload"));
            }

            cursor.report(self.sequence, total);

            let Some((sequence, epoch, total, start)) =
                cursor.pending()
            else {
                break;
            };

            let expected = ((total - start) as usize)
                .min(cw::INVENTORY_ROWS)
                * cw::INVENTORY_RECORD;

            let n = disk.inventory(start, total, &mut rows)
                .ok_or_else(|| error("Invalid physical inventory"))?;

            if n != expected {
                return Err(error("Incomplete physical inventory page"));
            }

            let page = cw::InventoryPage {
                archive: self.archive,
                session: self.session,
                sequence,
                epoch,
                total,
                start,
                records: &rows[..n],
            };

            let size = page.encode(&mut body)
                .ok_or_else(|| error("Invalid inventory encoding"))?;

            let reply = self.transport.request(
                cw::OP_SSD_INVENTORY,
                &body[..size],
            )?;

            let next = u32::from_be_bytes(
                reply.as_slice().try_into()
                    .map_err(|_| error("Invalid inventory ACK"))?,
            );

            if !cursor.acknowledge(
                (n / cw::INVENTORY_RECORD) as u32,
                next,
            ) {
                return Err(error("Incorrect inventory ACK"));
            }

            check(allowed)?;

            if cursor.pending().is_none() {
                // A fresh report after the final ACK is required
                // for server-side desired-map reconciliation.
                self.heartbeat(disk, 0, 0, allowed)?;
                return Ok(());
            }
        }

        Err(error("Inventory cursor ended unexpectedly"))
    }

    fn build(
        &mut self,
        action: u8,
        ticket: u64,
        start: u32,
    ) -> io::Result<(Instant, Vec<u8>)> {
        let request = cw::BuildRequest {
            archive: self.archive,
            session: self.session,
            sequence: self.sequence,
            action,
            ticket,
            start,
        };

        let bytes = request.encode()
            .ok_or_else(|| error("Invalid build request"))?;

        let sent = Instant::now();

        let reply = self.transport.request(
            cw::OP_SSD_BUILD,
            &bytes,
        )?;

        Ok((sent, reply))
    }

    fn renew(
        &mut self,
        disk: &impl Storage,
        ticket: &mut Ticket,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        check(allowed)?;

        if !ticket.live() {
            return Err(error("Preparation lease expired"));
        }

        let done = disk.used().checked_sub(ticket.base)
            .filter(|done| *done <= ticket.total)
            .ok_or_else(|| error("Invalid physical build progress"))?;

        self.heartbeat(disk, done, ticket.total, allowed)?;

        if !ticket.live() {
            return Err(error("Lease expired before renewal"));
        }

        let (sent, bytes) = self.build(
            cw::BUILD_RENEW,
            ticket.id,
            0,
        )?;

        let reply = cw::decode_build_reply(&bytes)
            .ok_or_else(|| error("Invalid renewal reply"))?;

        if !ticket.matches(&reply, cw::BUILD_RENEW)
            || !ticket.live()
        {
            return Err(error("Incorrect or expired renewal"));
        }

        ticket.deadline = Ticket::deadline(sent, reply.lease_ms)?;

        if !ticket.live() {
            return Err(error("Renewal arrived after expiry"));
        }

        check(allowed)
    }

    fn run(
        &mut self,
        disk: &mut impl Storage,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<PreparationReport> {
        if !self.bounds.valid()
            || self.session == 0
            || self.root.len() > cw::MAX_BODY - cw::REQUEST_HEAD
        {
            return Err(error("Invalid preparation configuration"));
        }

        let base = disk.used();
        let mut pending: Option<Ticket> = None;

        let result = (|| {
            self.upload_inventory(disk, allowed)?;

            check(allowed)?;

            let (_, bytes) = self.build(
                cw::BUILD_INSPECT, 0, 0,
            )?;

            let status = cw::decode_preparation_status(&bytes)
                .ok_or_else(|| error("Unavailable preparation comparison"))?;

            check(allowed)?;

            let room = (status.room_blocks != cw::UNKNOWN_U32)
                .then_some(status.room_blocks);

            if status.copyable == 0 {
                return Ok(PreparationReport {
                    desired: status.desired,
                    missing_before: status.missing,
                    copied: 0,
                    used_blocks: disk.used(),
                    room_blocks: room,
                    inventory_synced: true,
                });
            }

            // Do not request a ticket with unknown local capacity.
            if disk.free().is_none() {
                return Err(error("Actual SSD capacity unknown"));
            }

            let (sent, bytes) = self.build(
                cw::BUILD_BEGIN, 0, 0,
            )?;

            let begin = cw::decode_build_reply(&bytes)
                .ok_or_else(|| error("Invalid build reservation"))?;

            if begin.action != cw::BUILD_BEGIN {
                return Err(error("Unexpected build reservation"));
            }

            let mut ticket = Ticket {
                id: begin.ticket,
                total: begin.total,
                base: begin.base_used,
                target: begin.target_mib,
                deadline: Ticket::deadline(sent, begin.lease_ms)?,
            };

            // Remember the ticket for best-effort cancellation.
            pending = Some(ticket);

            if !ticket.live()
                || ticket.base != base
                || ticket.target != self.bounds.target_mib
                || ticket.total > status.copyable
                || ticket.total > status.missing
            {
                return Err(error("Reservation does not match local cache"));
            }

            let mut done = 0u32;

            while done < ticket.total {
                check(allowed)?;

                self.renew(disk, &mut ticket, allowed)?;

                let (sent, bytes) = self.build(
                    cw::BUILD_PAGE,
                    ticket.id,
                    done,
                )?;

                let page = cw::decode_build_reply(&bytes)
                    .ok_or_else(|| error("Invalid reserved build page"))?;

                let expected = (ticket.total - done)
                    .min(cw::BUILD_PAGE_ROWS as u32)
                    as usize;

                if !ticket.matches(&page, cw::BUILD_PAGE)
                    || page.start != done
                    || page.rows.len() != expected * cw::BUILD_ROW_BYTES
                {
                    return Err(error("Incorrect reserved build page"));
                }

                // PAGE may shorten a remaining lease; it must
                // never resurrect or extend the local reservation.
                ticket.deadline = ticket.deadline.min(
                    Ticket::deadline(sent, page.lease_ms)?,
                );

                if !ticket.live() {
                    return Err(error("Build page lease expired"));
                }

                for row in page.rows.chunks_exact(cw::BUILD_ROW_BYTES) {
                    check(allowed)?;

                    if !ticket.live() {
                        return Err(error("Build lease expired"));
                    }

                    if self.last_sync.is_none_or(|t| {
                        t.elapsed() >= HEARTBEAT
                    }) {
                        self.renew(disk, &mut ticket, allowed)?;
                    }

                    let (volume, block) = cw::decode_build_row(row)
                        .ok_or_else(|| error("Invalid reserved block"))?;

                    let slot = ticket.base.checked_add(done)
                        .ok_or_else(|| error("SSD slot overflow"))?;

                    if disk.used() != slot {
                        return Err(error("Unexpected physical slot"));
                    }

                    let deadline = ticket.deadline;

                    let report_deadline = self.last_sync
                        .and_then(|t| t.checked_add(MAX_REPORT_AGE))
                        .ok_or_else(|| error("Missing fresh heartbeat"))?;

                    let copy_allowed = || {
                        allowed()
                            && Instant::now() < deadline
                            && Instant::now() < report_deadline
                    };

                    // Physical implementation includes:
                    // USB identity, real free-space measurement,
                    // source read, SSD sync, readback and publication.
                    disk.copy(
                        volume,
                        block,
                        slot,
                        ticket.target,
                        &copy_allowed,
                    )?;

                    if disk.used() != slot + 1 {
                        return Err(error("Block was not published"));
                    }

                    done += 1;
                }
            }

            check(allowed)?;

            if !ticket.live() {
                return Err(error("Lease expired before finish"));
            }

            self.heartbeat(
                disk,
                ticket.total,
                ticket.total,
                allowed,
            )?;

            if !ticket.live()
                || disk.used() != ticket.base + ticket.total
            {
                return Err(error("Incomplete physical build"));
            }

            let (_, bytes) = self.build(
                cw::BUILD_FINISH,
                ticket.id,
                0,
            )?;

            let reply = cw::decode_build_reply(&bytes)
                .ok_or_else(|| error("Invalid build completion"))?;

            if !ticket.matches(&reply, cw::BUILD_FINISH) {
                return Err(error("Incorrect build completion"));
            }

            pending = None;

            // Upload the actual changed physical inventory, never
            // the list of blocks that had merely been requested.
            self.upload_inventory(disk, allowed)?;

            Ok(PreparationReport {
                desired: status.desired,
                missing_before: status.missing,
                copied: done,
                used_blocks: disk.used(),
                room_blocks: room,
                inventory_synced: true,
            })
        })();

        if result.is_err() {
            if let Some(ticket) = pending {
                // Best effort only. A server outage cannot keep
                // local ownership alive indefinitely.
                //
                // No new preparation heartbeat after cancellation.
                let _ = self.build(
                    cw::BUILD_CANCEL,
                    ticket.id,
                    0,
                );
            }
        }

        result.map_err(|e| {
            io::Error::other(format!(
                "SSD preparation stopped after {} published blocks: {e}",
                disk.used().saturating_sub(base),
            ))
        })
    }
}

/// Entry point intended for the lifecycle integration in the next batch.
///
/// A caller must first verify the registered runtime supports the same
/// stable cache lock and must guarantee its lifecycle permission.
/// The physical ownership remains held across all CONTROL exchanges.
pub(crate) fn prepare(
    endpoint: SocketAddrV4,
    root: &[u8],
    app0: &Path,
    source: &VerifiedReplica,
    bounds: Bounds,
    allowed: &dyn Fn() -> bool,
    published: &dyn Fn(),
) -> io::Result<PreparationReport> {
    check(allowed)?;

    if !bounds.valid() {
        return Err(error("Invalid SSD capacity bounds"));
    }

    let transport = TcpControl::connect(endpoint)?;

    check(allowed)?;

    let mut disk = Physical {
        cache: Cache::open(app0, source, allowed)?,
        source,
        published,
    };

    let mut client = Client {
        transport,
        archive: source.archive_id(),
        root,
        session: session_id()?,
        sequence: 0,
        bounds,
        last_sync: None,
    };

    client.run(&mut disk, allowed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::{Cell, RefCell},
        net::TcpListener,
        rc::Rc,
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fault {
        None,
        BadPage,
        RejectRenew,
        ExpiredBegin,
    }

    struct FakeDisk {
        rows: Vec<[u8; 16]>,
        room: Option<u64>,
        permission: Rc<Cell<bool>>,
        cancel_after_one: bool,
    }

    impl FakeDisk {
        fn new() -> Self {
            Self {
                rows: Vec::new(),
                room: Some(2 * 1024 * 1024 * 1024),
                permission: Rc::new(Cell::new(true)),
                cancel_after_one: false,
            }
        }
    }

    impl Storage for FakeDisk {
        fn used(&self) -> u32 {
            self.rows.len() as u32
        }

        fn free(&self) -> Option<u64> {
            self.room
        }

        fn inventory(
            &self,
            start: u32,
            total: u32,
            out: &mut [u8],
        ) -> Option<usize> {
            let rows = self.rows.get(start as usize..total as usize)?;

            let n = rows.len().min(out.len() / 16);

            for (dst, row) in out[..n * 16]
                .chunks_exact_mut(16)
                .zip(rows.iter())
            {
                dst.copy_from_slice(row);
            }

            Some(n * 16)
        }

        fn copy(
            &mut self,
            volume: u16,
            block: u32,
            slot: u32,
            target: u32,
            allowed: &dyn Fn() -> bool,
        ) -> io::Result<()> {
            check(allowed)?;

            assert_eq!(slot, self.used());
            assert_eq!(target, 64);
            assert_eq!(volume, 3);

            // Only the two server-selected rows are legal.
            assert_eq!(block, 17 + slot);

            self.rows.push(
                crate::ssd_prepare::Record {
                    volume,
                    block,
                    length: 262144,
                    crc: 123,
                }.encode(),
            );

            if self.cancel_after_one {
                self.permission.set(false);
            }

            Ok(())
        }
    }

    #[derive(Default)]
    struct Observed {
        sequence: u64,
        used: u32,
        done: u32,
        total: u32,
        free: u64,
        inventory_totals: Vec<u32>,
        actions: Vec<u8>,
    }

    struct Fake {
        observed: Rc<RefCell<Observed>>,
        fault: Fault,
    }

    impl Exchange for Fake {
        fn request(
            &mut self,
            op: u32,
            body: &[u8],
        ) -> io::Result<Vec<u8>> {
            let mut state = self.observed.borrow_mut();

            match op {
                cw::OP_CONTROL_SYNC => {
                    let r = cw::decode_request(body).unwrap();

                    assert_eq!(r.active_mode, cw::MODE_PREPARATION);
                    assert_eq!(r.usb_state, cw::USB_PREPARATION);
                    assert_eq!(r.learning_mode, 0);
                    assert_eq!(r.ack_id, 0);
                    assert_eq!(r.archive, [7; 16]);
                    assert_eq!(r.session, 99);
                    assert_eq!(r.root, b"fixture");

                    assert_eq!(r.sequence, state.sequence + 1);

                    state.sequence = r.sequence;
                    state.used = r.used_blocks;
                    state.done = r.build_done;
                    state.total = r.build_total;
                    state.free = r.free_bytes;

                    Ok(cw::SyncReply::idle(
                        r.session,
                        r.sequence,
                    ).encode().unwrap().to_vec())
                }

                cw::OP_SSD_INVENTORY => {
                    let p = cw::decode_inventory(body).unwrap();

                    assert_eq!(p.sequence, state.sequence);
                    assert_eq!(p.total, state.used);

                    if p.end() == p.total {
                        state.inventory_totals.push(p.total);
                    }

                    Ok(p.end().to_be_bytes().to_vec())
                }

                cw::OP_SSD_BUILD => {
                    let r = cw::decode_build_request(body).unwrap();

                    assert_eq!(r.sequence, state.sequence);

                    state.actions.push(r.action);

                    if r.action == cw::BUILD_INSPECT {
                        let known = state.free != cw::UNKNOWN_U64;

                        return Ok(cw::PreparationStatus {
                            desired: 2,
                            missing: 2,
                            copyable: if known { 2 } else { 0 },
                            room_blocks: if known {
                                256
                            } else {
                                cw::UNKNOWN_U32
                            },
                        }.encode().unwrap().to_vec());
                    }

                    if r.action == cw::BUILD_RENEW
                        && self.fault == Fault::RejectRenew
                    {
                        return Err(error("Renewal refused"));
                    }

                    let mut rows = Vec::new();
                    let mut start = 0;

                    if r.action == cw::BUILD_PAGE {
                        if self.fault == Fault::BadPage {
                            start = 1;
                            rows.extend([0, 3, 0, 0, 0, 0, 0, 18]);
                        } else {
                            assert_eq!(r.start, 0);
                            rows.extend([0, 3, 0, 0, 0, 0, 0, 17]);
                            rows.extend([0, 3, 0, 0, 0, 0, 0, 18]);
                        }
                    }

                    if r.action == cw::BUILD_FINISH {
                        assert_eq!(state.used, 2);
                        assert_eq!(state.done, 2);
                        assert_eq!(state.total, 2);
                    }

                    let lease = match r.action {
                        cw::BUILD_FINISH | cw::BUILD_CANCEL => 0,
                        cw::BUILD_BEGIN
                            if self.fault == Fault::ExpiredBegin =>
                        {
                            std::thread::sleep(Duration::from_millis(20));
                            1
                        }
                        _ => 9000,
                    };

                    let reply = cw::BuildReply {
                        action: r.action,
                        ticket: 47,
                        total: 2,
                        base_used: 0,
                        target_mib: 64,
                        lease_ms: lease,
                        start,
                        rows: &rows,
                    };

                    let mut output = [0; cw::BUILD_REPLY_MAX];

                    let n = reply.encode(&mut output).unwrap();

                    Ok(output[..n].to_vec())
                }

                _ => panic!("Non-CONTROL operation attempted"),
            }
        }
    }

    fn client(
        fault: Fault,
    ) -> (Client<'static, Fake>, Rc<RefCell<Observed>>) {
        let observed = Rc::new(RefCell::new(Observed::default()));

        let client = Client {
            transport: Fake {
                observed: observed.clone(),
                fault,
            },
            archive: [7; 16],
            root: b"fixture",
            session: 99,
            sequence: 0,
            bounds: Bounds {
                min_mib: 32,
                target_mib: 64,
                max_mib: 128,
            },
            last_sync: None,
        };

        (client, observed)
    }

    #[test]
    fn offline_control_build_publishes_actual_inventory() {
        let mut disk = FakeDisk::new();

        let (mut client, observed) = client(Fault::None);

        let result = client.run(&mut disk, &|| true).unwrap();

        assert_eq!(result.copied, 2);
        assert_eq!(result.used_blocks, 2);
        assert!(result.inventory_synced);

        let observed = observed.borrow();

        assert_eq!(observed.inventory_totals, vec![0, 2]);

        assert_eq!(observed.actions, vec![
            cw::BUILD_INSPECT,
            cw::BUILD_BEGIN,
            cw::BUILD_RENEW,
            cw::BUILD_PAGE,
            cw::BUILD_FINISH,
        ]);
    }

    #[test]
    fn offline_control_unknown_capacity_never_reserves() {
        let mut disk = FakeDisk::new();
        disk.room = None;

        let (mut client, observed) = client(Fault::None);

        let result = client.run(&mut disk, &|| true).unwrap();

        assert_eq!(result.room_blocks, None);
        assert_eq!(result.copied, 0);
        assert_eq!(result.missing_before, 2);
        assert_eq!(disk.used(), 0);

        assert_eq!(
            observed.borrow().actions,
            vec![cw::BUILD_INSPECT],
        );
    }

    #[test]
    fn offline_control_wrong_page_is_never_copied() {
        let mut disk = FakeDisk::new();

        let (mut client, observed) = client(Fault::BadPage);

        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.used(), 0);

        assert_eq!(
            observed.borrow().actions.last(),
            Some(&cw::BUILD_CANCEL),
        );
    }

    #[test]
    fn offline_control_renewal_refusal_prevents_copy() {
        let mut disk = FakeDisk::new();

        let (mut client, observed) = client(Fault::RejectRenew);

        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.used(), 0);

        assert_eq!(
            observed.borrow().actions.last(),
            Some(&cw::BUILD_CANCEL),
        );
    }

    #[test]
    fn offline_control_expired_reservation_cannot_write() {
        let mut disk = FakeDisk::new();

        let (mut client, observed) = client(Fault::ExpiredBegin);

        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.used(), 0);

        assert_eq!(
            observed.borrow().actions.last(),
            Some(&cw::BUILD_CANCEL),
        );
    }

    #[test]
    fn offline_control_game_start_stops_after_published_block() {
        let mut disk = FakeDisk::new();

        disk.cancel_after_one = true;

        let flag = disk.permission.clone();

        let (mut client, observed) = client(Fault::None);

        assert!(client.run(&mut disk, &|| flag.get()).is_err());

        assert_eq!(disk.used(), 1);

        let observed = observed.borrow();

        assert!(!observed.actions.contains(&cw::BUILD_FINISH));

        assert_eq!(
            observed.actions.last(),
            Some(&cw::BUILD_CANCEL),
        );
    }

    #[test]
    fn offline_control_uses_real_bnp2_control_framing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let (mut io, _) = listener.accept().unwrap();

            let mut header = [0; 28];

            io.read_exact(&mut header).unwrap();

            assert_eq!(&header[..4], b"BNP2");
            assert_eq!(
                &header[4..8],
                &cw::OP_CONTROL_SYNC.to_be_bytes(),
            );

            assert_eq!(&header[12..20], &[0; 8]);
            assert_eq!(&header[24..28], &[0; 4]);

            let size = u32::from_be_bytes(
                header[20..24].try_into().unwrap(),
            ) as usize;

            let mut payload = vec![0; size];

            io.read_exact(&mut payload).unwrap();

            assert_eq!(payload, b"fixture");

            let mut reply = [0; 24];
            reply[..4].copy_from_slice(b"BNP2");
            reply[8..12].copy_from_slice(&header[8..12]);
            reply[20..24].copy_from_slice(&4u32.to_be_bytes());

            io.write_all(&reply).unwrap();
            io.write_all(b"okay").unwrap();
        });

        let io = TcpStream::connect(address).unwrap();

        io.set_read_timeout(Some(SOCKET_TIMEOUT)).unwrap();
        io.set_write_timeout(Some(SOCKET_TIMEOUT)).unwrap();

        let mut client = TcpControl {
            io,
            id: 0,
            poisoned: false,
        };

        assert!(client.request(3, b"data").is_err());

        assert_eq!(
            client.request(cw::OP_CONTROL_SYNC, b"fixture").unwrap(),
            b"okay",
        );

        server.join().unwrap();
    }
}
