//! Offline SSD preparation over CONTROL only.
//!
//! The Rust server selects blocks. The physical cache owns the
//! local file lock. The caller supplies the lifecycle permission.
//! This module does not activate preparation automatically.

use crate::ssd_control_wire as cw;
use crate::ssd_prepare::{Cache, Record, VerifiedReplica};

use std::{
    io::{self, Read, Write},
    net::{SocketAddrV4, TcpStream},
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const CONTROL_PORT: u16 = 18775;
const OP_SSD_SETTINGS: u32 = 16;
const OP_ENGINE_SETTINGS: u32 = 17;
const HEARTBEAT: Duration = Duration::from_secs(1);
const MAX_REPORT_AGE: Duration = Duration::from_secs(4);
const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);
const FREE_RESERVE_BYTES: u64 = 256 * 1024 * 1024;

// OP16/17 short Manager exchanges must not race each other for the only
// remaining CONTROL permit while the game owns its persistent connection.
// This mutex is never used by DATA or held by the long-running idle worker.
static SETTINGS_EXCHANGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

pub(crate) fn settings_exchange(endpoint: SocketAddrV4, request: &serde_json::Value)
    -> io::Result<serde_json::Value>
{
    let _guard = SETTINGS_EXCHANGE.lock().map_err(|_| error("Settings exchange lock poisoned"))?;
    let mut transport = TcpControl::connect(endpoint)?;
    let body = serde_json::to_vec(request).map_err(io::Error::other)?;
    if body.len() > 2048 { return Err(error("SSD settings too large")); }
    let body = transport.request(OP_SSD_SETTINGS, &body)?;
    let response: serde_json::Value = serde_json::from_slice(&body).map_err(io::Error::other)?;
    if response["title_id"] != request["title_id"]
        || !response["revision"].as_u64().is_some_and(|n| n <= u32::MAX as u64)
        || !response["conflict"].is_boolean()
    { return Err(error("Invalid SSD settings response")); }
    Ok(response)
}

/// Read the same interval summary as the server dashboard. No settings mutation.
pub(crate) fn monitor_io(endpoint: SocketAddrV4, root: &[u8]) -> io::Result<serde_json::Value> {
    if root.is_empty() || root.len() > 4000 { return Err(error("Invalid monitor root")); }
    let mut body = b"GET_IO\0".to_vec();
    body.extend_from_slice(root);
    let response = TcpControl::connect(endpoint)?.request(OP_ENGINE_SETTINGS, &body)?;
    let v: serde_json::Value = serde_json::from_slice(&response).map_err(io::Error::other)?;
    if v["available"] != true || v["source_layout"] != "lan_usb1_usb2"
        || !v["span_us"].as_u64().is_some_and(|n| n > 0)
        || !v["age_ms"].as_u64().is_some_and(|n| n <= 3000) {
        return Err(error("No fresh server sample for this title"));
    }
    Ok(v)
}

pub(crate) fn engine_exchange(endpoint: SocketAddrV4, request: Option<&serde_json::Value>)
    -> io::Result<serde_json::Value> {
    let _guard = SETTINGS_EXCHANGE.lock().map_err(|_| error("Settings exchange lock poisoned"))?;
    let body=match request {
        Some(value) => serde_json::to_vec(value).map_err(io::Error::other)?,
        None => b"GET".to_vec(),
    };
    let exchange = || TcpControl::connect(endpoint)?.request(OP_ENGINE_SETTINGS, &body);
    // A GET is read-only. One bounded retry tolerates a just-released
    // admission slot. Never replay a command after an uncertain response.
    let reply=match exchange() {
        Err(e) if request.is_none() && matches!(e.kind(),
            io::ErrorKind::ConnectionReset | io::ErrorKind::ConnectionAborted |
            io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof) => {
            std::thread::sleep(Duration::from_millis(150));
            exchange()?
        }
        result => result?,
    };
    let v:serde_json::Value=serde_json::from_slice(&reply).map_err(io::Error::other)?;
    if let Some(req)=request {
        if v["queued"] != true || v["session"] != req["session"] || !v["command_id"].is_string() {
            return Err(error("Invalid engine command response"));
        }
    } else if v["available"] != true || !v["active_sessions"].is_u64() {
        return Err(error("Invalid engine status response"));
    }
    Ok(v)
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
                    | OP_SSD_SETTINGS
                    | OP_ENGINE_SETTINGS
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

        let context = |step: &str, e: io::Error|
            io::Error::new(e.kind(), format!("CONTROL OP{op} {step}: {e}"));
        self.io.write_all(&header).map_err(|e| context("write header", e))?;
        self.io.write_all(body).map_err(|e| context("write body", e))?;

        let mut response = [0u8; 24];
        self.io.read_exact(&mut response).map_err(|e| context("read header", e))?;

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

        self.io.read_exact(&mut output).map_err(|e| context("read body", e))?;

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
    pub(crate) removed: u32,
    pub(crate) shrink_reserved: Option<u32>,
    pub(crate) missing_after: Option<u32>,
    pub(crate) used_blocks: u32,
    pub(crate) room_blocks: Option<u32>,
    pub(crate) inventory_synced: bool,
}

/// Session-local tuning; the selected maximum is a ceiling, not a promise
/// to make a slow USB read outlive its CONTROL lease.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OfflineOptions {
    pub(crate) batch_mib:u32,
    pub(crate) sorted:bool,
}
impl Default for OfflineOptions {
    fn default()->Self { Self {batch_mib:4,sorted:true} }
}
impl OfflineOptions {
    fn blocks(self)->Option<usize> {
        matches!(self.batch_mib,1|2|4|8|16).then(|| (self.batch_mib as usize)*4)
    }
}

fn next_batch(current:usize, maximum:usize, elapsed:Duration)->usize {
    if elapsed>Duration::from_millis(750) { (current/2).max(1) }
    else if elapsed<Duration::from_millis(250) { current.saturating_mul(2).min(maximum) }
    else { current }
}

trait Storage {
    fn evict(
        &mut self,
        expected_base: u32,
        slot: u32,
        record: [u8; cw::INVENTORY_RECORD],
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()>;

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

    fn batch_limit(&self)->usize { 1 }
    fn copy_batch(&mut self,rows:&[(u16,u32)],slot:u32,target_mib:u32,
        allowed:&dyn Fn()->bool)->io::Result<()> {
        for (i,&(volume,block)) in rows.iter().enumerate() {
            self.copy(volume,block,slot+i as u32,target_mib,allowed)?;
        }
        Ok(())
    }
}

struct Physical<'a> {
    cache: Cache,
    source: &'a VerifiedReplica,
    options: OfflineOptions,
    published: &'a dyn Fn(),
    evicted: &'a dyn Fn(),
}

impl Storage for Physical<'_> {
    fn evict(
        &mut self,
        expected_base: u32,
        slot: u32,
        record: [u8; cw::INVENTORY_RECORD],
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<()> {
        let expected = Record::decode(&record)
            .ok_or_else(|| error("Invalid physical eviction record"))?;

        self.cache.evict_one(
            expected_base, slot, expected, allowed,
        )?;

        // Count only a completely committed physical eviction.
        (self.evicted)();

        Ok(())
    }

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

    fn batch_limit(&self)->usize {
        self.options.blocks().unwrap_or(1)
    }
    fn copy_batch(&mut self,rows:&[(u16,u32)],slot:u32,target_mib:u32,
        allowed:&dyn Fn()->bool)->io::Result<()> {
        let records=self.cache.append_batch(self.source,rows,slot,target_mib,self.options.sorted,allowed)?;
        // Advance progress only after the durable metadata barrier succeeds.
        for _ in records { (self.published)(); }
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

    fn run_shrink(
        &mut self,
        disk: &mut impl Storage,
        status: cw::PreparationStatus,
        allowed: &dyn Fn() -> bool,
    ) -> io::Result<PreparationReport> {
        check(allowed)?;

        let base = disk.used();
        let min_slots = self.bounds.min_mib * 4;
        let target_slots = self.bounds.target_mib * 4;

        let free = disk.free()
            .ok_or_else(|| error("Actual SSD capacity unknown"))?;

        let configured_limit = base > target_slots;

        if !configured_limit && free >= FREE_RESERVE_BYTES {
            return Err(error("No current physical shrink pressure"));
        }

        let (sent, bytes) = self.build(
            cw::BUILD_SHRINK, 0, 0,
        )?;

        let grant = cw::decode_shrink_grant(&bytes)
            .ok_or_else(|| error("Invalid SSD shrink grant"))?;

        let reserved = (
            grant.rows.len() / cw::SHRINK_ROW_BYTES
        ) as u32;

        if grant.sequence != self.sequence
            || grant.base_used != base
            || grant.target_mib != self.bounds.target_mib
            || reserved > base.saturating_sub(min_slots)
            || (configured_limit
                && reserved > base.saturating_sub(target_slots))
        {
            return Err(error("SSD shrink grant exceeds local bounds"));
        }

        // Validate every exact physical record before removing even
        // the first block. The wire guarantees descending slots.
        for row in grant.rows.chunks_exact(cw::SHRINK_ROW_BYTES) {
            let (slot, expected) = cw::decode_shrink_row(row)
                .ok_or_else(|| error("Invalid reserved SSD victim"))?;

            let mut actual = [0; cw::INVENTORY_RECORD];

            if disk.inventory(slot, base, &mut actual)
                    != Some(cw::INVENTORY_RECORD)
                || actual != expected
            {
                return Err(error("SSD shrink inventory mismatch"));
            }
        }

        let mut removed = 0u32;

        if reserved != 0 {
            let report_deadline = self.last_sync
                .and_then(|at| at.checked_add(MAX_REPORT_AGE))
                .ok_or_else(|| error("Missing fresh shrink heartbeat"))?;

            let deadline = Ticket::deadline(
                sent, grant.lease_ms,
            )?.min(report_deadline);

            if Instant::now() >= deadline {
                return Err(error("SSD shrink reservation expired"));
            }

            for row in grant.rows.chunks_exact(cw::SHRINK_ROW_BYTES) {
                if !allowed() || Instant::now() >= deadline {
                    break;
                }

                let Some(free) = disk.free() else {
                    break;
                };

                let used = disk.used();

                if used <= min_slots
                    || (configured_limit && used <= target_slots)
                    || (!configured_limit && free >= FREE_RESERVE_BYTES)
                {
                    break;
                }

                let expected_base = base.checked_sub(removed)
                    .ok_or_else(|| error("Invalid physical shrink progress"))?;

                if used != expected_base {
                    return Err(error("SSD shrink inventory changed"));
                }

                let (slot, record) = cw::decode_shrink_row(row)
                    .ok_or_else(|| error("Invalid SSD eviction row"))?;

                let permitted = || {
                    allowed() && Instant::now() < deadline
                };

                disk.evict(
                    expected_base, slot, record, &permitted,
                )?;

                if disk.used() != expected_base - 1 {
                    return Err(error("SSD eviction was not committed"));
                }

                removed += 1;
            }
        }

        if removed == 0 && !allowed() {
            return Err(error("SSD shrink cancelled before removal"));
        }

        let mut after = Some(status);
        let mut inventory_synced = true;

        if removed != 0 {
            if allowed() {
                // Publish actual occupancy and records, not the
                // requested removal list.
                self.upload_inventory(disk, allowed)?;

                let (_, bytes) = self.build(
                    cw::BUILD_INSPECT, 0, 0,
                )?;

                after = Some(
                    cw::decode_preparation_status(&bytes)
                        .ok_or_else(|| error(
                            "Missing post-shrink comparison"
                        ))?
                );
            } else {
                // Gameplay/lifecycle cancellation takes precedence.
                // A later idle slice will upload the physical map.
                inventory_synced = false;
                after = None;
            }
        }

        Ok(PreparationReport {
            desired: after.map_or(status.desired, |s| s.desired),
            missing_before: status.missing,
            copied: 0,
            removed,
            shrink_reserved: Some(reserved),
            missing_after: after.map(|s| s.missing),
            used_blocks: disk.used(),
            room_blocks: after.and_then(|s| {
                (s.room_blocks != cw::UNKNOWN_U32)
                    .then_some(s.room_blocks)
            }),
            inventory_synced,
        })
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

            // The console only checks whether it is appropriate to
            // ask. Every selected block comes from the Rust server.
            if disk.free().is_some_and(|free| {
                disk.used() > self.bounds.target_mib * 4
                    || free < FREE_RESERVE_BYTES
            }) {
                // Do not mix additions and removals in a single slice.
                return self.run_shrink(disk, status, allowed);
            }

            if status.copyable == 0 {
                return Ok(PreparationReport {
                    desired: status.desired,
                    missing_before: status.missing,
                    copied: 0,
                    removed: 0,
                    shrink_reserved: None,
                    missing_after: Some(status.missing),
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
            let maximum=disk.batch_limit().clamp(1,crate::ssd_prepare::MAX_BATCH_BLOCKS);
            // Start conservatively on slow/removable media. Grow up to
            // the selected maximum based on actual end-to-end batch time.
            let mut batch=1usize;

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

                // Validate the entire server page before copying any part of it.
                let rows: Vec<(u16,u32)> = page.rows.chunks_exact(cw::BUILD_ROW_BYTES)
                    .map(|row|cw::decode_build_row(row).ok_or_else(||error("Invalid reserved block")))
                    .collect::<io::Result<_>>()?;
                let mut at=0usize;
                while at<rows.len() {
                    check(allowed)?;
                    if !ticket.live() { return Err(error("Build lease expired")); }
                    if self.last_sync.is_none_or(|t|t.elapsed()>=HEARTBEAT) {
                        self.renew(disk,&mut ticket,allowed)?;
                    }
                    // If the physical capacity has changed since reservation,
                    // keep the batch small enough for the remaining real room.
                    let free=disk.free().ok_or_else(||error("Actual SSD capacity unknown"))?;
                    let room=free.saturating_sub(FREE_RESERVE_BYTES)/(262144+16);
                    if room==0 { return Err(error("SSD batch has no physical room")); }
                    let n=batch.min(rows.len()-at).min(room.min(crate::ssd_prepare::MAX_BATCH_BLOCKS as u64) as usize);
                    let slot=ticket.base.checked_add(done).ok_or_else(||error("SSD slot overflow"))?;
                    if disk.used()!=slot { return Err(error("Unexpected physical slot")); }
                    let deadline=ticket.deadline;
                    let report_deadline=self.last_sync.and_then(|t|t.checked_add(MAX_REPORT_AGE))
                        .ok_or_else(||error("Missing fresh heartbeat"))?;
                    let copy_allowed=||allowed() && Instant::now()<deadline && Instant::now()<report_deadline;
                    let started=Instant::now();
                    disk.copy_batch(&rows[at..at+n],slot,ticket.target,&copy_allowed)?;
                    if disk.used()!=slot+n as u32 { return Err(error("Batch was not published")); }
                    done+=n as u32;
                    at+=n;
                    batch=next_batch(batch,maximum,started.elapsed());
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
                removed: 0,
                shrink_reserved: None,
                missing_after: Some(status.missing.saturating_sub(done)),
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
            io::Error::new(e.kind(), format!(
                "SSD preparation stopped after {} additions and {} removals: {e}",
                disk.used().saturating_sub(base),
                base.saturating_sub(disk.used()),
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
    options: OfflineOptions,
    allowed: &dyn Fn() -> bool,
    published: &dyn Fn(),
    evicted: &dyn Fn(),
) -> io::Result<PreparationReport> {
    check(allowed)?;

    if !bounds.valid() || options.blocks().is_none() {
        return Err(error("Invalid SSD capacity or batch settings"));
    }

    let transport = TcpControl::connect(endpoint)?;

    check(allowed)?;

    let mut disk = Physical {
        cache: Cache::open(app0, source, allowed)?,
        source,
        options,
        published,
        evicted,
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

    #[test]
    fn adaptive_batch_limit_tracks_elapsed_time() {
        assert_eq!(OfflineOptions::default().blocks(),Some(16));
        assert_eq!(next_batch(4,16,Duration::from_millis(90)),8);
        assert_eq!(next_batch(16,16,Duration::from_millis(90)),16);
        assert_eq!(next_batch(16,16,Duration::from_millis(900)),8);
        assert_eq!(next_batch(1,16,Duration::from_millis(900)),1);
        assert_eq!(next_batch(8,16,Duration::from_millis(500)),8);
        assert!(OfflineOptions{batch_mib:3,sorted:true}.blocks().is_none());
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Fault {
        None,
        BadPage,
        RejectRenew,
        ExpiredBegin,
        BadShrinkRecord,
        ExpiredShrink,
        EmptyShrink,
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
        fn evict(
            &mut self,
            expected_base: u32,
            slot: u32,
            record: [u8; cw::INVENTORY_RECORD],
            allowed: &dyn Fn() -> bool,
        ) -> io::Result<()> {
            check(allowed)?;

            if self.used() != expected_base
                || self.rows.get(slot as usize) != Some(&record)
            {
                return Err(error("Fake physical eviction mismatch"));
            }

            self.rows.swap_remove(slot as usize);

            self.room = self.room.map(|free| {
                free.saturating_add(262144)
            });

            if self.cancel_after_one {
                self.permission.set(false);
            }

            Ok(())
        }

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

                    if r.action == cw::BUILD_SHRINK {
                        let mut rows = Vec::new();

                        if self.fault != Fault::EmptyShrink {
                            for slot in [1u32, 0] {
                                rows.extend_from_slice(
                                    &slot.to_be_bytes()
                                );

                                let record = Record {
                                    volume: 3,
                                    block: 17 + slot,
                                    length: 262144,
                                    crc: if self.fault == Fault::BadShrinkRecord
                                        && slot == 0
                                    {
                                        124
                                    } else {
                                        123
                                    },
                                };

                                rows.extend_from_slice(&record.encode());
                            }
                        }

                        let lease_ms = if rows.is_empty() {
                            0
                        } else if self.fault == Fault::ExpiredShrink {
                            std::thread::sleep(
                                Duration::from_millis(20)
                            );
                            1
                        } else {
                            cw::SHRINK_LEASE_MS
                        };

                        let grant = cw::ShrinkGrant {
                            sequence: r.sequence,
                            base_used: state.used,
                            target_mib: 64,
                            lease_ms,
                            rows: &rows,
                        };

                        let mut out = [0; cw::SHRINK_REPLY_MAX];

                        let n = grant.encode(&mut out).unwrap();

                        return Ok(out[..n].to_vec());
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

    fn shrink_disk() -> FakeDisk {
        let mut disk = FakeDisk::new();

        disk.room = Some(FREE_RESERVE_BYTES - 2 * 262144);

        for block in 17..20 {
            disk.rows.push(Record {
                volume: 3,
                block,
                length: 262144,
                crc: 123,
            }.encode());
        }

        disk
    }

    #[test]
    fn offline_control_shrink_reports_actual_inventory() {
        let mut disk = shrink_disk();

        let (mut client, observed) = client(Fault::None);
        client.bounds.min_mib = 0;

        let result = client.run(&mut disk, &|| true).unwrap();

        assert_eq!(result.removed, 2);
        assert_eq!(result.copied, 0);
        assert_eq!(result.shrink_reserved, Some(2));
        assert_eq!(result.used_blocks, 1);
        assert!(result.inventory_synced);

        let remaining = Record::decode(&disk.rows[0]).unwrap();

        assert_eq!(remaining.block, 19);

        let observed = observed.borrow();

        assert_eq!(observed.inventory_totals, vec![3, 1]);

        assert_eq!(observed.actions, vec![
            cw::BUILD_INSPECT,
            cw::BUILD_SHRINK,
            cw::BUILD_INSPECT,
        ]);
    }

    #[test]
    fn offline_control_shrink_bad_record_removes_nothing() {
        let mut disk = shrink_disk();
        let original = disk.rows.clone();

        let (mut client, _) = client(Fault::BadShrinkRecord);
        client.bounds.min_mib = 0;

        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.rows, original);
    }

    #[test]
    fn offline_control_shrink_expired_grant_removes_nothing() {
        let mut disk = shrink_disk();
        let original = disk.rows.clone();

        let (mut client, _) = client(Fault::ExpiredShrink);
        client.bounds.min_mib = 0;

        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.rows, original);
    }

    #[test]
    fn offline_control_shrink_rejects_below_minimum() {
        let mut disk = shrink_disk();
        let original = disk.rows.clone();

        let (mut client, _) = client(Fault::None);

        // Default minimum is 32 MiB; a three-block cache
        // cannot be reduced under these configured bounds.
        assert!(client.run(&mut disk, &|| true).is_err());
        assert_eq!(disk.rows, original);
    }

    #[test]
    fn offline_control_shrink_empty_grant_does_not_copy() {
        let mut disk = shrink_disk();

        let (mut client, observed) = client(Fault::EmptyShrink);
        client.bounds.min_mib = 0;

        let result = client.run(&mut disk, &|| true).unwrap();

        assert_eq!(result.removed, 0);
        assert_eq!(result.copied, 0);
        assert_eq!(result.shrink_reserved, Some(0));
        assert_eq!(disk.used(), 3);

        assert_eq!(observed.borrow().actions, vec![
            cw::BUILD_INSPECT,
            cw::BUILD_SHRINK,
        ]);
    }

    #[test]
    fn offline_control_shrink_game_start_stops_after_one() {
        let mut disk = shrink_disk();
        disk.cancel_after_one = true;

        let flag = disk.permission.clone();

        let (mut client, observed) = client(Fault::None);
        client.bounds.min_mib = 0;

        let result = client.run(&mut disk, &|| flag.get()).unwrap();

        assert_eq!(result.removed, 1);
        assert_eq!(result.copied, 0);
        assert_eq!(result.used_blocks, 2);
        assert_eq!(result.missing_after, None);
        assert!(!result.inventory_synced);

        assert_eq!(observed.borrow().inventory_totals, vec![3]);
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
