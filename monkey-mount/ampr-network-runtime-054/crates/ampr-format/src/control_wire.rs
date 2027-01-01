// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared CONTROL_SYNC wire format. No allocation, I/O or platform hooks.

pub const OP_CONTROL_SYNC: u32 = 11;
pub const MAX_BODY: usize = 4096;
pub const REQUEST_HEAD: usize = 82;
pub const REPLY_LEN: usize = 41;
pub const MAX_LEASE_MS: u32 = 10_000;

// MCS2 adds a policy extension after the existing root bytes.
pub const POLICY_LEN: usize = 20;

pub const SOURCE_UNKNOWN: u8 = 0;
pub const SOURCE_UNAVAILABLE: u8 = 1;
pub const SOURCE_VERIFIED: u8 = 2;
pub const SETTING_UNKNOWN: u8 = 255;

const POLICY_SSD: u8 = 1;
const POLICY_DURING_GAME: u8 = 2;
const POLICY_AUTO_MODE: u8 = 4;
const POLICY_CACHE_WRITABLE: u8 = 8;
const POLICY_FLAGS: u8 = 15;

// Manager preparation is not a running Single or Dual game.
pub const MODE_PREPARATION: u8 = 3;

// Local preparation owns the USB/SSD preparation resources.
// This is a reported state, not proof of a physical file lock.
pub const USB_PREPARATION: u8 = 5;
// USB fill worker ready; direct USB data reader may also be enabled.
pub const USB_FILLER_READY: u8 = 6;

pub const UNKNOWN_U32: u32 = u32::MAX;
pub const UNKNOWN_U64: u64 = u64::MAX;

pub const CMD_NONE: u8 = 0;
pub const CMD_START_BUILD: u8 = 1;
pub const CMD_CANCEL_BUILD: u8 = 2;
pub const CMD_RETURN_USB: u8 = 3;
pub const CMD_SINGLE: u8 = 4;
pub const CMD_DUAL: u8 = 5;
pub const CMD_LEARNING: u8 = 6;
pub const CMD_SSD_CAPACITY: u8 = 7;

pub const CMD_READER_LIMITS: u8 = 8;

// Independent roles for the already verified USB source and provisioned SSD.
pub const CMD_SOURCE_ROLES: u8 = 9;

// MCS3 appends a six-byte reader plan; MCS5 expands it to eight bytes.
// Both keep the MCS2 policy unchanged.
// CMD10 changes roles, limits and USB batch targets as one transaction.
pub const CMD_ENGINE_TUNING: u8 = 10;
pub const LEGACY_ENGINE_STATUS_LEN: usize = 6;
pub const ENGINE_STATUS_LEN: usize = 8;
pub const USB_BATCH_MIB: [u32; 10] = [1, 2, 4, 8, 12, 16, 20, 24, 28, 32];
pub const USB_BATCH_WINDOWS: [u32; 10] = [4, 8, 12, 16, 20, 24, 28, 32, 1, 2];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineTuning {
    pub lan: u32,
    pub ssd: u32,
    pub usb: u32,
    pub usb_reader: bool,
    pub usb_filler: bool,
    pub ssd_assist: bool,
    pub adaptive: bool,
    pub min_mib: u32,
    pub initial_mib: u32,
    pub max_mib: u32,
    pub batch_windows: u32,
}

impl EngineTuning {
    pub fn encode(self) -> Option<u64> {
        if ![self.lan, self.ssd, self.usb].iter().all(|v| (1..=4).contains(v))
            || self.min_mib > self.initial_mib || self.initial_mib > self.max_mib {
            return None;
        }
        let idx = |v| USB_BATCH_MIB.iter().position(|&n| n == v).map(|i| i as u64);
        let win = USB_BATCH_WINDOWS.iter().position(|&n| n == self.batch_windows)? as u64;
        let (min, initial, max) = (idx(self.min_mib)?, idx(self.initial_mib)?, idx(self.max_mib)?);
        let base = u64::from(self.lan - 1) | (u64::from(self.ssd - 1) << 2)
            | (u64::from(self.usb - 1) << 4)
            | ((self.usb_reader as u64) << 6) | ((self.usb_filler as u64) << 7)
            | ((self.ssd_assist as u64) << 8) | ((self.adaptive as u64) << 9);
        if max < 4 && self.batch_windows == 8 {
            return Some(base | (min << 10) | (initial << 12) | (max << 14));
        }
        // Preserve all original indices. Bits 25..29 belong to LAN.
        // Bit 30 with index 1 or 2 selects the matching short window count.
        let win = if win < 8 { win } else { (1u64 << 8) | (win - 7) };
        Some(base | (min << 10) | (initial << 14) | (max << 18) | (win << 22) | (1 << 31))
    }

    pub fn decode(n: u64) -> Option<Self> {
        let lanes = |shift: u32| ((n >> shift) & 3) as u32 + 1;
        let (min_mib, initial_mib, max_mib, batch_windows) = if n >> 16 == 0 {
            (1u32 << ((n >> 10) & 3), 1u32 << ((n >> 12) & 3), 1u32 << ((n >> 14) & 3), 8)
        } else {
            if n >> 32 != 0 || n & (1 << 31) == 0 || n & 0x3e00_0000 != 0 { return None; }
            let size = |shift: u32| USB_BATCH_MIB.get(((n >> shift) & 15) as usize).copied();
            let index = ((n >> 22) & 7) as usize;
            let windows = if n & (1 << 30) == 0 { USB_BATCH_WINDOWS[index] }
                else if matches!(index, 1 | 2) { index as u32 } else { return None };
            (size(10)?, size(14)?, size(18)?, windows)
        };
        let v = Self {
            lan: lanes(0), ssd: lanes(2), usb: lanes(4),
            usb_reader: n & (1 << 6) != 0, usb_filler: n & (1 << 7) != 0,
            ssd_assist: n & (1 << 8) != 0, adaptive: n & (1 << 9) != 0,
            min_mib, initial_mib, max_mib, batch_windows,
        };
        // One canonical encoding per assignment. Reserved / invalid values fail.
        (v.encode()? == n).then_some(v)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineStatus {
    pub requested: EngineTuning,
    pub lan: u8,
    pub ssd: u8,
    pub usb: u8,
    pub capacity: u8,
}

impl EngineStatus {
    fn encode(self) -> Option<[u8; ENGINE_STATUS_LEN]> {
        let v = self.requested;
        if self.capacity > 10 || u32::from(self.lan) > v.lan
            || u32::from(self.ssd) > v.ssd || u32::from(self.usb) > v.usb
            || (self.capacity != 0 && self.lan == 0)
            || (!v.ssd_assist && self.ssd != 0) || (!v.usb_reader && self.usb != 0)
            || u32::from(self.lan) + u32::from(self.ssd) + u32::from(self.usb) > u32::from(self.capacity)
        { return None; }
        let n = (v.encode()? as u32).to_be_bytes();
        Some([n[0], n[1], n[2], n[3], self.lan, self.ssd, self.usb, self.capacity])
    }
    fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != ENGINE_STATUS_LEN { return None; }
        let v = Self { requested: EngineTuning::decode(u64::from(u32::from_be_bytes([b[0], b[1], b[2], b[3]])))?,
            lan: b[4], ssd: b[5], usb: b[6], capacity: b[7] };
        v.encode()?;
        Some(v)
    }
}

// MCS6: LAN + two independent USB readers; no SSD/cache role.
// Reuse the canonical size word twice, rejecting all legacy SSD/fill bits.
pub const CMD_MULTI_TUNING: u8 = 11;
pub const MULTI_STATUS_LEN: usize = 14;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MultiTuning {
    pub usb: [EngineTuning; 2],
    pub lan_batch_mib:u32,
    pub lan_batch_windows:u32,
}
impl MultiTuning {
    pub fn encode(self) -> Option<u64> {
        let [a,b]=self.usb;
        if a.lan!=b.lan || [a,b].iter().any(|t| t.ssd!=1 || t.ssd_assist || t.usb_filler) {return None;}
        // The existing BNP2 exact READ limit is 4 MiB. Bits 25..29
        // were reserved in USB1's word; USB2 stays exactly canonical.
        let size=[1,2,4].iter().position(|&n|n==self.lan_batch_mib)?;
        let windows=[1,2,4,8,16,32].iter().position(|&n|n==self.lan_batch_windows)?;
        let code=(size*6+windows) as u64;
        Some(a.encode()? | (code<<25) | (b.encode()? << 32))
    }
    pub fn decode(n:u64)->Option<Self>{
        let code=((n>>25)&31) as usize;
        let v=Self{usb:[EngineTuning::decode(n & 0xffff_ffff & !(31<<25))?,EngineTuning::decode(n>>32)?],
            lan_batch_mib:*[1,2,4].get(code/6)?,lan_batch_windows:[1,2,4,8,16,32][code%6]};
        (v.encode()?==n).then_some(v)
    }
    pub fn lan(self)->u32 {self.usb[0].lan}
    pub fn wanted(self)->[u32;3]{
        [self.lan(),if self.usb[0].usb_reader {self.usb[0].usb}else{0},
        if self.usb[1].usb_reader {self.usb[1].usb}else{0}]
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MultiStatus {
    pub requested: MultiTuning,
    pub assigned: [u8;3], // LAN, USB1, USB2
    pub capacity: u8,
    pub present: u8, // verified at mount
    pub healthy: u8, // present and not failed
}
impl MultiStatus {
    fn encode(self)->Option<[u8;MULTI_STATUS_LEN]>{
        let requested=self.requested.wanted();
        if self.capacity>10 || self.present&!3!=0 || self.healthy&!self.present!=0
            || self.assigned.iter().zip(requested).any(|(&n,r)|u32::from(n)>r)
            || self.assigned.iter().map(|&n|u32::from(n)).sum::<u32>()>u32::from(self.capacity)
            || (self.capacity!=0 && self.assigned[0]==0)
            || (self.healthy&1==0 && self.assigned[1]!=0)
            || (self.healthy&2==0 && self.assigned[2]!=0) {return None;}
        let mut b=[0;MULTI_STATUS_LEN];
        b[..8].copy_from_slice(&self.requested.encode()?.to_be_bytes());
        b[8..11].copy_from_slice(&self.assigned);
        b[11]=self.capacity;b[12]=self.present;b[13]=self.healthy;
        Some(b)
    }
    fn decode(b:&[u8])->Option<Self>{
        if b.len()!=MULTI_STATUS_LEN{return None;}
        let s=Self{requested:MultiTuning::decode(u64::from_be_bytes(b[..8].try_into().ok()?))?,
            assigned:b[8..11].try_into().ok()?,capacity:b[11],present:b[12],healthy:b[13]};
        s.encode()?;Some(s)
    }
}
pub fn decode_multi_status(b:&[u8])->Option<MultiStatus>{
    if b.get(..4)?!=b"MCS6"{return None;}
    decode_policy_request(b)?;
    MultiStatus::decode(b.get(b.len().checked_sub(MULTI_STATUS_LEN)?..)?)
}

fn engine_status_len(magic: &[u8]) -> Option<usize> {
    match magic {
        b"MCS3" => Some(LEGACY_ENGINE_STATUS_LEN),
        b"MCS5" => Some(ENGINE_STATUS_LEN),
        b"MCS6" => Some(MULTI_STATUS_LEN),
        _ => None,
    }
}
fn decode_engine_tail(magic: &[u8], b: &[u8]) -> Option<EngineStatus> {
    match magic {
        b"MCS5" => EngineStatus::decode(b),
        b"MCS3" if b.len() == LEGACY_ENGINE_STATUS_LEN => {
            EngineStatus::decode(&[0, 0, b[0], b[1], b[2], b[3], b[4], b[5]])
        }
        _ => None,
    }
}
pub fn decode_engine_status(b: &[u8]) -> Option<EngineStatus> {
    let magic = b.get(..4)?;
    let len = engine_status_len(magic)?;
    decode_policy_request(b)?;
    decode_engine_tail(magic, b.get(b.len().checked_sub(len)?..)?)
}

pub fn encode_source_roles(usb_reader: bool, usb_filler: bool, ssd_assist: bool) -> u64 {
    u64::from(usb_reader) | (u64::from(usb_filler) << 1) | (u64::from(ssd_assist) << 2)
}

pub fn decode_source_roles(argument: u64) -> Option<(bool, bool, bool)> {
    if argument > 7 { return None; }
    Some((argument & 1 != 0, argument & 2 != 0, argument & 4 != 0))
}



pub fn encode_reader_limits(lan: u32, ssd: u32) -> Option<u64> {
    if !(1..=4).contains(&lan) || !(1..=4).contains(&ssd) {
        return None;
    }
    Some((u64::from(lan) << 8) | u64::from(ssd))
}

pub fn decode_reader_limits(argument: u64) -> Option<(u32, u32)> {
    if argument > 0xffff {
        return None;
    }

    let lan = (argument >> 8) as u32;
    let ssd = (argument & 0xff) as u32;

    encode_reader_limits(lan, ssd)?;
    Some((lan, ssd))
}


pub const ACK_NONE: u8 = 0;
pub const ACK_ACCEPTED: u8 = 1;
pub const ACK_RUNNING: u8 = 2;
pub const ACK_DONE: u8 = 3;
pub const ACK_REJECTED: u8 = 4;
pub const ACK_FAILED: u8 = 5;
pub const ACK_CANCELLED: u8 = 6;

fn get32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(
        b.get(at..at + 4)?.try_into().ok()?,
    ))
}

fn get64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(
        b.get(at..at + 8)?.try_into().ok()?,
    ))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncRequest<'a> {
    pub archive: [u8; 16],
    pub session: u64,
    pub sequence: u64,
    pub ack_id: u64,
    pub ack_state: u8,

    // 0 unknown, 1 Single, 2 Dual, 3 Manager preparation.
    pub active_mode: u8,

    // 0 unknown, 1 unavailable, 2 reader, 3 parked,
    // 4 game-time copying, 5 Manager preparation, 6 SSD filler ready.
    pub usb_state: u8,

    // 0 off, 1 LEARN, 2 DEEP LEARN, 255 unknown.
    pub learning_mode: u8,

    // SSD slots are 256 KiB. Capacity limits are MiB.
    pub used_blocks: u32,
    pub min_mib: u32,
    pub target_mib: u32,
    pub max_mib: u32,
    pub free_bytes: u64,

    pub build_done: u32,
    pub build_total: u32,

    pub root: &'a [u8],
}

/// Effective user policy, not a reservation or physical lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PolicySnapshot {
    pub ssd_enabled: bool,
    pub update_during_game: bool,
    pub automatic_mode: bool,
    pub cache_writable: bool,

    pub lan_source: u8,
    pub usb_source: u8,
    pub lan_lanes: u8,
    pub usb_adaptive: u8,

    pub min_mib: u32,
    pub initial_mib: u32,
    pub max_mib: u32,
}

impl PolicySnapshot {
    pub fn bounds_known(&self) -> bool {
        self.min_mib >= 64
            && self.min_mib <= self.initial_mib
            && self.initial_mib <= self.max_mib
            && self.max_mib <= 40960
    }

    pub fn valid(&self) -> bool {
        let unknown =
            self.min_mib == UNKNOWN_U32
            && self.initial_mib == UNKNOWN_U32
            && self.max_mib == UNKNOWN_U32;

        self.lan_source <= SOURCE_VERIFIED
            && self.usb_source <= SOURCE_VERIFIED
            && self.lan_lanes <= 4
            && matches!(self.usb_adaptive, 0 | 1 | SETTING_UNKNOWN)
            && (self.bounds_known() || unknown)
            && (self.ssd_enabled || !self.update_during_game)
            && (self.ssd_enabled || !self.cache_writable)
    }

    /// Permission only. Session freshness, current source health
    /// and reservation ownership still require separate checks.
    pub fn permits_automatic_mode(
        &self,
        report: &SyncRequest<'_>,
    ) -> bool {
        self.valid()
            && report.valid()
            && self.automatic_mode
            && self.lan_source == SOURCE_VERIFIED
            && self.usb_source == SOURCE_VERIFIED
            && matches!(report.active_mode, 1 | 2)
            && matches!(report.learning_mode, 1 | 2)
    }

    /// Permission only, not authorization for physical writes.
    pub fn permits_cache_update(
        &self,
        report: &SyncRequest<'_>,
    ) -> bool {
        if !self.valid()
            || !report.valid()
            || !self.ssd_enabled
            || !self.cache_writable
            || !self.bounds_known()
            || self.usb_source != SOURCE_VERIFIED
            || report.min_mib != self.min_mib
            || report.max_mib != self.max_mib
            || report.target_mib < self.min_mib
            || report.target_mib > self.max_mib
            || report.used_blocks == UNKNOWN_U32
            || report.used_blocks > 163840
            || report.free_bytes == UNKNOWN_U64
        {
            return false;
        }

        match report.active_mode {
            MODE_PREPARATION => {
                report.usb_state == USB_PREPARATION
            }
            1 | 2 => {
                self.update_during_game
                    && self.lan_source == SOURCE_VERIFIED
            }
            _ => false,
        }
    }

    fn encode_into(&self, out: &mut [u8]) -> Option<()> {
        if !self.valid() || out.len() != POLICY_LEN {
            return None;
        }

        out.fill(0);

        out[0] =
            (u8::from(self.ssd_enabled) * POLICY_SSD)
            | (u8::from(self.update_during_game) * POLICY_DURING_GAME)
            | (u8::from(self.automatic_mode) * POLICY_AUTO_MODE)
            | (u8::from(self.cache_writable) * POLICY_CACHE_WRITABLE);

        out[1] = self.lan_source;
        out[2] = self.usb_source;
        out[3] = self.lan_lanes;
        out[4] = self.usb_adaptive;

        // Reserved bytes 5..8 must remain zero.
        out[8..12].copy_from_slice(&self.min_mib.to_be_bytes());
        out[12..16].copy_from_slice(&self.initial_mib.to_be_bytes());
        out[16..20].copy_from_slice(&self.max_mib.to_be_bytes());

        Some(())
    }

    fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != POLICY_LEN
            || b[0] & !POLICY_FLAGS != 0
            || b[5..8] != [0, 0, 0]
        {
            return None;
        }

        let p = Self {
            ssd_enabled: b[0] & POLICY_SSD != 0,
            update_during_game: b[0] & POLICY_DURING_GAME != 0,
            automatic_mode: b[0] & POLICY_AUTO_MODE != 0,
            cache_writable: b[0] & POLICY_CACHE_WRITABLE != 0,
            lan_source: b[1],
            usb_source: b[2],
            lan_lanes: b[3],
            usb_adaptive: b[4],
            min_mib: get32(b, 8)?,
            initial_mib: get32(b, 12)?,
            max_mib: get32(b, 16)?,
        };

        p.valid().then_some(p)
    }
}

impl SyncRequest<'_> {

    pub fn encode_with_engine(&self, policy: &PolicySnapshot, status: &EngineStatus, out: &mut [u8]) -> Option<usize> {
        let status = status.encode()?;
        let n = self.encode_with_policy(policy, out)?;
        let end = n.checked_add(ENGINE_STATUS_LEN)?;
        if end > MAX_BODY { return None; }
        out.get_mut(n..end)?.copy_from_slice(&status);
        out[..4].copy_from_slice(b"MCS5");
        Some(end)
    }

    pub fn encode_with_multi(&self, policy:&PolicySnapshot,status:&MultiStatus,out:&mut[u8])->Option<usize>{
        let tail=status.encode()?;
        let n=self.encode_with_policy(policy,out)?;
        let end=n.checked_add(MULTI_STATUS_LEN)?;
        if end>MAX_BODY{return None;}
        out.get_mut(n..end)?.copy_from_slice(&tail);
        out[..4].copy_from_slice(b"MCS6");
        Some(end)
    }

    /// Explicit MCS2 encoding. Existing MCS1 remains unchanged.
    pub fn encode_with_policy(
        &self,
        policy: &PolicySnapshot,
        out: &mut [u8],
    ) -> Option<usize> {
        let base_len = REQUEST_HEAD.checked_add(self.root.len())?;
        let total = base_len.checked_add(POLICY_LEN)?;

        if total > MAX_BODY || !policy.valid() {
            return None;
        }

        let b = out.get_mut(..total)?;

        if self.encode(&mut b[..base_len])? != base_len {
            return None;
        }

        b[..4].copy_from_slice(b"MCS2");
        policy.encode_into(&mut b[base_len..])?;

        Some(total)
    }

    fn valid(&self) -> bool {
        if self.session == 0
            || self.sequence == 0
            || self.ack_state > ACK_CANCELLED
            || (self.ack_id == 0) != (self.ack_state == ACK_NONE)
            || self.active_mode > MODE_PREPARATION
            || self.usb_state > USB_FILLER_READY
            || (self.usb_state == USB_FILLER_READY && self.active_mode != 2)
            || (self.active_mode == MODE_PREPARATION)
                != (self.usb_state == USB_PREPARATION)
            || (self.active_mode == MODE_PREPARATION
                && (self.learning_mode != 0 || self.ack_id != 0))
            || !matches!(self.learning_mode, 0..=2 | 255)
            || self.root.len() > MAX_BODY - REQUEST_HEAD
        {
            return false;
        }

        let all_known = [
            self.min_mib,
            self.target_mib,
            self.max_mib,
        ].iter().all(|v| *v != UNKNOWN_U32);

        let all_unknown = [
            self.min_mib,
            self.target_mib,
            self.max_mib,
        ].iter().all(|v| *v == UNKNOWN_U32);

        if !all_known && !all_unknown {
            return false;
        }

        if all_known
            && !(self.min_mib <= self.target_mib
                && self.target_mib <= self.max_mib)
        {
            return false;
        }

        if self.build_done != UNKNOWN_U32
            && self.build_total != UNKNOWN_U32
            && self.build_done > self.build_total
        {
            return false;
        }

        true
    }

    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if !self.valid() {
            return None;
        }

        let n = REQUEST_HEAD + self.root.len();
        let b = out.get_mut(..n)?;

        b[..4].copy_from_slice(b"MCS1");
        b[4..20].copy_from_slice(&self.archive);
        b[20..28].copy_from_slice(&self.session.to_be_bytes());
        b[28..36].copy_from_slice(&self.sequence.to_be_bytes());
        b[36..44].copy_from_slice(&self.ack_id.to_be_bytes());

        b[44] = self.ack_state;
        b[45] = self.active_mode;
        b[46] = self.usb_state;
        b[47] = self.learning_mode;

        b[48..52].copy_from_slice(&self.used_blocks.to_be_bytes());
        b[52..56].copy_from_slice(&self.min_mib.to_be_bytes());
        b[56..60].copy_from_slice(&self.target_mib.to_be_bytes());
        b[60..64].copy_from_slice(&self.max_mib.to_be_bytes());
        b[64..72].copy_from_slice(&self.free_bytes.to_be_bytes());
        b[72..76].copy_from_slice(&self.build_done.to_be_bytes());
        b[76..80].copy_from_slice(&self.build_total.to_be_bytes());

        b[80..82].copy_from_slice(
            &(self.root.len() as u16).to_be_bytes(),
        );

        b[82..].copy_from_slice(self.root);

        Some(n)
    }
}

/// Strict legacy decoder: MCS2 must be consumed explicitly.
pub fn decode_request(b: &[u8]) -> Option<SyncRequest<'_>> {
    decode_request_body(b, b"MCS1")
}

pub fn decode_policy_request(
    b: &[u8],
) -> Option<(SyncRequest<'_>, PolicySnapshot)> {
    if b.len() > MAX_BODY {
        return None;
    }

    let magic: &[u8; 4] = b.get(..4)?.try_into().ok()?;
    let extended = engine_status_len(magic);
    if extended.is_none() && magic != b"MCS2" { return None; }
    let policy_end = b.len().checked_sub(extended.unwrap_or(0))?;
    let n = policy_end.checked_sub(POLICY_LEN)?;
    let report = decode_request_body(b.get(..n)?, magic)?;
    let policy = PolicySnapshot::decode(b.get(n..policy_end)?)?;
    if magic==b"MCS6" {
        let v=MultiStatus::decode(b.get(policy_end..)?)?.requested;
        if policy.lan_lanes!=v.lan() as u8 || policy.ssd_enabled || policy.cache_writable
            || policy.update_during_game || report.learning_mode!=0 {return None;}
    } else if extended.is_some() {
        let v = decode_engine_tail(magic, b.get(policy_end..)?)?.requested;
        if policy.lan_lanes != v.lan as u8 || policy.ssd_enabled != v.ssd_assist
            || policy.update_during_game != (v.ssd_assist && v.usb_filler)
            || policy.usb_adaptive != if v.usb_reader {u8::from(v.adaptive)} else {SETTING_UNKNOWN} {
            return None;
        }
    }

    Some((report, policy))
}

fn decode_request_body<'a>(
    b: &'a [u8],
    magic: &[u8; 4],
) -> Option<SyncRequest<'a>> {
    if b.len() < REQUEST_HEAD
        || b.len() > MAX_BODY
        || &b[..4] != magic
    {
        return None;
    }

    let root_len =
        u16::from_be_bytes(b[80..82].try_into().ok()?) as usize;

    if root_len != b.len() - REQUEST_HEAD {
        return None;
    }

    let r = SyncRequest {
        archive: b[4..20].try_into().ok()?,
        session: get64(b, 20)?,
        sequence: get64(b, 28)?,
        ack_id: get64(b, 36)?,
        ack_state: b[44],
        active_mode: b[45],
        usb_state: b[46],
        learning_mode: b[47],
        used_blocks: get32(b, 48)?,
        min_mib: get32(b, 52)?,
        target_mib: get32(b, 56)?,
        max_mib: get32(b, 60)?,
        free_bytes: get64(b, 64)?,
        build_done: get32(b, 72)?,
        build_total: get32(b, 76)?,
        root: &b[82..],
    };

    r.valid().then_some(r)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyncReply {
    pub session: u64,
    pub sequence: u64,
    pub command_id: u64,
    pub lease_ms: u32,
    pub command: u8,
    pub argument: u64,
}

impl SyncReply {
    pub fn idle(session: u64, sequence: u64) -> Self {
        Self {
            session,
            sequence,
            command_id: 0,
            lease_ms: 0,
            command: CMD_NONE,
            argument: 0,
        }
    }

    fn valid(&self) -> bool {
        if self.session == 0 || self.sequence == 0 {
            return false;
        }

        if self.command == CMD_NONE {
            return self.command_id == 0
                && self.lease_ms == 0
                && self.argument == 0;
        }

        if self.command_id == 0
            || self.lease_ms == 0
            || self.lease_ms > MAX_LEASE_MS
        {
            return false;
        }

        match self.command {
            CMD_START_BUILD => self.argument != 0,
            CMD_CANCEL_BUILD | CMD_RETURN_USB
                | CMD_SINGLE | CMD_DUAL => self.argument == 0,
            CMD_LEARNING => self.argument <= 2,
            CMD_READER_LIMITS => {
                decode_reader_limits(self.argument).is_some()
            }
            CMD_SOURCE_ROLES => decode_source_roles(self.argument).is_some(),
            CMD_ENGINE_TUNING => EngineTuning::decode(self.argument).is_some(),
            CMD_MULTI_TUNING => MultiTuning::decode(self.argument).is_some(),
            CMD_SSD_CAPACITY => {
                self.argument < u64::from(UNKNOWN_U32)
            }
            _ => false,
        }
    }

    pub fn encode(&self) -> Option<[u8; REPLY_LEN]> {
        if !self.valid() {
            return None;
        }

        let mut b = [0; REPLY_LEN];

        b[..4].copy_from_slice(b"MCR1");
        b[4..12].copy_from_slice(&self.session.to_be_bytes());
        b[12..20].copy_from_slice(&self.sequence.to_be_bytes());
        b[20..28].copy_from_slice(&self.command_id.to_be_bytes());
        b[28..32].copy_from_slice(&self.lease_ms.to_be_bytes());
        b[32] = self.command;
        b[33..41].copy_from_slice(&self.argument.to_be_bytes());

        Some(b)
    }
}

pub fn decode_reply(b: &[u8]) -> Option<SyncReply> {
    if b.len() != REPLY_LEN || &b[..4] != b"MCR1" {
        return None;
    }

    let r = SyncReply {
        session: get64(b, 4)?,
        sequence: get64(b, 12)?,
        command_id: get64(b, 20)?,
        lease_ms: get32(b, 28)?,
        command: b[32],
        argument: get64(b, 33)?,
    };

    r.valid().then_some(r)
}


/// Validate a logical capacity change without removing map records.
pub fn capacity_target_allowed(
    used_blocks: u32,
    min_mib: u32,
    current_mib: u32,
    max_mib: u32,
    free_bytes: u64,
    requested_mib: u32,
) -> bool {
    const MAX_MAP_MIB: u32 = 40960;
    const BLOCK_BYTES: u64 = 256 * 1024;
    const FREE_RESERVE_BYTES: u64 = 256 * 1024 * 1024;

    if used_blocks == UNKNOWN_U32
        || free_bytes == UNKNOWN_U64
        || max_mib > MAX_MAP_MIB
        || min_mib > current_mib
        || current_mib > max_mib
        || requested_mib < min_mib
        || requested_mib > max_mib
    {
        return false;
    }

    let target_blocks = requested_mib * 4;

    let Some(remaining) = target_blocks.checked_sub(used_blocks) else {
        // This would require removing published records.
        return false;
    };

    let required = u64::from(remaining) * BLOCK_BYTES;

    required <= free_bytes.saturating_sub(FREE_RESERVE_BYTES)
}

/// Client-side sequence and command acknowledgement.
/// Unknown commands remain rejected; supported executors are called once.
#[derive(Default)]
pub struct ClientCursor {
    sequence: u64,
    ack_id: u64,
    ack_state: u8,
}

impl ClientCursor {
    pub fn advance(&mut self) -> Option<u64> {
        self.sequence = self.sequence.checked_add(1)?;
        Some(self.sequence)
    }

    pub fn ack(&self) -> (u64, u8) {
        (self.ack_id, self.ack_state)
    }

    pub fn observe(
        &mut self,
        session: u64,
        reply: &SyncReply,
    ) -> bool {
        self.observe_with(session, reply, |_, _| ACK_REJECTED)
    }

    pub fn observe_with(
        &mut self,
        session: u64,
        reply: &SyncReply,
        execute: impl FnOnce(u8, u64) -> u8,
    ) -> bool {
        if !reply.valid()
            || reply.session != session
            || reply.sequence != self.sequence
        {
            return false;
        }

        if reply.command == CMD_NONE {
            return true;
        }

        if reply.command_id < self.ack_id {
            return false;
        }

        if reply.command_id == self.ack_id {
            return true;
        }

        self.ack_id = reply.command_id;

        let result = execute(reply.command, reply.argument);

        self.ack_state = match result {
            ACK_DONE | ACK_REJECTED | ACK_FAILED => result,
            _ => ACK_REJECTED,
        };

        true
    }
}

#[cfg(test)]
mod client_tests {
    use super::*;

    #[test]
    fn logical_capacity_requires_known_space_and_preserves_records() {
        let gib = 1024u64 * 1024 * 1024;

        assert!(capacity_target_allowed(
            256, 64, 256, 1024, 2 * gib, 512
        ));

        assert!(capacity_target_allowed(
            256, 64, 512, 1024, 2 * gib, 128
        ));

        assert!(!capacity_target_allowed(
            1024, 64, 512, 1024, 2 * gib, 128
        ));

        assert!(!capacity_target_allowed(
            0, 64, 256, 1024, UNKNOWN_U64, 512
        ));

        assert!(!capacity_target_allowed(
            0, 64, 256, 1024, 1024 * 1024, 512
        ));

        assert!(!capacity_target_allowed(
            0, 64, 256, 1024, 2 * gib, 2048
        ));
    }

    #[test]
    fn client_executes_current_command_exactly_once() {
        let mut c = ClientCursor::default();
        assert_eq!(c.advance(), Some(1));

        let mut r = SyncReply {
            session: 11,
            sequence: 1,
            command_id: 7,
            lease_ms: 1000,
            command: CMD_SSD_CAPACITY,
            argument: 1024,
        };

        let mut calls = 0;

        assert!(c.observe_with(11, &r, |command, argument| {
            calls += 1;
            assert_eq!(command, CMD_SSD_CAPACITY);
            assert_eq!(argument, 1024);
            ACK_DONE
        }));

        assert_eq!(c.ack(), (7, ACK_DONE));

        assert!(c.observe_with(11, &r, |_, _| {
            calls += 1;
            ACK_FAILED
        }));

        assert_eq!(calls, 1);
        assert_eq!(c.ack(), (7, ACK_DONE));

        assert_eq!(c.advance(), Some(2));

        assert!(!c.observe_with(11, &r, |_, _| {
            panic!("stale command executed")
        }));

        r.sequence = 2;

        assert!(!c.observe_with(12, &r, |_, _| {
            panic!("foreign session executed")
        }));

        r.command_id = 8;

        assert!(c.observe_with(11, &r, |_, _| ACK_REJECTED));
        assert_eq!(c.ack(), (8, ACK_REJECTED));
    }

    #[test]
    fn client_rejects_unimplemented_commands_once() {
        let mut c = ClientCursor::default();

        assert_eq!(c.advance(), Some(1));

        let mut r = SyncReply {
            session: 11,
            sequence: 1,
            command_id: 7,
            lease_ms: 1000,
            command: CMD_SSD_CAPACITY,
            argument: 1024,
        };

        assert!(c.observe(11, &r));
        assert_eq!(c.ack(), (7, ACK_REJECTED));

        assert!(c.observe(11, &r));
        assert_eq!(c.ack(), (7, ACK_REJECTED));

        assert_eq!(c.advance(), Some(2));

        assert!(!c.observe(11, &r));

        r.sequence = 2;
        r.command_id = 6;

        assert!(!c.observe(11, &r));

        assert!(c.observe(11, &SyncReply::idle(11, 2)));
        assert_eq!(c.ack(), (7, ACK_REJECTED));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status() -> SyncRequest<'static> {
        SyncRequest {
            archive: [7; 16],
            session: 11,
            sequence: 1,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: 2,
            usb_state: 2,
            learning_mode: 1,
            used_blocks: 512,
            min_mib: 256,
            target_mib: 256,
            max_mib: 40960,
            free_bytes: UNKNOWN_U64,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        }
    }

    fn policy_v2_fixture() -> PolicySnapshot {
        PolicySnapshot {
            ssd_enabled: true,
            update_during_game: true,
            automatic_mode: true,
            cache_writable: true,
            lan_source: SOURCE_VERIFIED,
            usb_source: SOURCE_VERIFIED,
            lan_lanes: 4,
            usb_adaptive: 1,
            min_mib: 256,
            initial_mib: 256,
            max_mib: 1024,
        }
    }

    fn policy_v2_status() -> SyncRequest<'static> {
        let mut r = status();
        r.max_mib = 1024;
        r.free_bytes = 4 * 1024 * 1024 * 1024;
        r
    }

    #[test]
    fn filler_ready_round_trip_is_dual_only() {
        let mut r = status();
        r.usb_state = USB_FILLER_READY;
        let mut b = [0; MAX_BODY];
        let n = r.encode(&mut b).unwrap();
        assert_eq!(decode_request(&b[..n]), Some(r));
        r.active_mode = 1;
        assert!(r.encode(&mut b).is_none());
    }

    #[test]
    fn policy_v3_round_trip_and_rejects_bad_extension() {
        let r = policy_v2_status();
        let p = policy_v2_fixture();
        let requested = EngineTuning {lan:u32::from(p.lan_lanes),ssd:2,usb:2,
            usb_reader:p.usb_adaptive!=SETTING_UNKNOWN,usb_filler:p.update_during_game,
            ssd_assist:p.ssd_enabled,adaptive:p.usb_adaptive==1,
            min_mib:1,initial_mib:2,max_mib:32,batch_windows:24};
        let e=EngineStatus {requested,lan:p.lan_lanes,ssd:0,usb:0,capacity:4};
        let mut b=[0;MAX_BODY];
        let n=r.encode_with_engine(&p,&e,&mut b).unwrap();
        assert_eq!(&b[..4],b"MCS5");
        assert_eq!(decode_policy_request(&b[..n]),Some((r,p)));
        assert_eq!(decode_engine_status(&b[..n]),Some(e));
        assert!(decode_request(&b[..n]).is_none());
        for len in 0..n { assert!(decode_policy_request(&b[..len]).is_none()); }
        b[n-1]=11;
        assert!(decode_engine_status(&b[..n]).is_none());
        let old = EngineTuning { max_mib:8, batch_windows:8, ..requested };
        let word = (old.encode().unwrap() as u16).to_be_bytes();
        let base = r.encode_with_policy(&p, &mut b).unwrap();
        b[..4].copy_from_slice(b"MCS3");
        b[base..base+6].copy_from_slice(&[word[0], word[1], e.lan, e.ssd, e.usb, e.capacity]);
        assert_eq!(decode_engine_status(&b[..base+6]),Some(EngineStatus { requested:old, ..e }));
    }

    #[test]
    fn policy_v2_round_trip_and_version_separation() {
        let r = policy_v2_status();
        let p = policy_v2_fixture();
        let mut b = [0; MAX_BODY];

        let n = r.encode_with_policy(&p, &mut b).unwrap();

        assert_eq!(&b[..4], b"MCS2");
        assert_eq!(n, REQUEST_HEAD + r.root.len() + POLICY_LEN);
        assert_eq!(decode_policy_request(&b[..n]), Some((r, p)));
        assert!(decode_request(&b[..n]).is_none());

        for end in 0..n {
            assert!(decode_policy_request(&b[..end]).is_none());
        }

        assert!(decode_policy_request(&b[..n + 1]).is_none());

        let n = r.encode(&mut b).unwrap();

        assert_eq!(&b[..4], b"MCS1");
        assert_eq!(decode_request(&b[..n]), Some(r));
        assert!(decode_policy_request(&b[..n]).is_none());
    }

    #[test]
    fn policy_v2_rejects_malformed_extension() {
        let r = policy_v2_status();
        let p = policy_v2_fixture();
        let mut b = [0; MAX_BODY];

        let n = r.encode_with_policy(&p, &mut b).unwrap();
        let at = n - POLICY_LEN;

        for (index, bad) in [
            (0, 128), (1, 3), (2, 3), (3, 5),
            (4, 2), (5, 1), (6, 1), (7, 1),
        ] {
            let old = b[at + index];
            b[at + index] = bad;
            assert!(decode_policy_request(&b[..n]).is_none());
            b[at + index] = old;
        }

        let mut bad = p;
        bad.initial_mib = 2048;
        assert!(r.encode_with_policy(&bad, &mut b).is_none());

        bad = p;
        bad.ssd_enabled = false;
        assert!(r.encode_with_policy(&bad, &mut b).is_none());
    }

    #[test]
    fn policy_v2_unknown_capabilities_do_not_authorize() {
        let mut r = policy_v2_status();
        let mut p = policy_v2_fixture();

        p.lan_source = SOURCE_UNKNOWN;
        p.usb_source = SOURCE_UNKNOWN;
        p.lan_lanes = 0;
        p.usb_adaptive = SETTING_UNKNOWN;
        p.min_mib = UNKNOWN_U32;
        p.initial_mib = UNKNOWN_U32;
        p.max_mib = UNKNOWN_U32;

        r.min_mib = UNKNOWN_U32;
        r.target_mib = UNKNOWN_U32;
        r.max_mib = UNKNOWN_U32;
        r.used_blocks = UNKNOWN_U32;
        r.free_bytes = UNKNOWN_U64;

        assert!(p.valid());
        assert!(!p.bounds_known());
        assert!(!p.permits_automatic_mode(&r));
        assert!(!p.permits_cache_update(&r));

        let mut b = [0; MAX_BODY];
        let n = r.encode_with_policy(&p, &mut b).unwrap();

        assert_eq!(decode_policy_request(&b[..n]), Some((r, p)));
    }

    #[test]
    fn policy_v2_user_permissions_are_independent() {
        let mut r = policy_v2_status();
        let mut p = policy_v2_fixture();

        assert!(p.permits_automatic_mode(&r));
        assert!(p.permits_cache_update(&r));

        p.automatic_mode = false;
        assert!(!p.permits_automatic_mode(&r));
        assert!(p.permits_cache_update(&r));

        p.update_during_game = false;
        assert!(!p.permits_cache_update(&r));

        p.automatic_mode = true;
        assert!(p.permits_automatic_mode(&r));

        r.learning_mode = 0;
        assert!(!p.permits_automatic_mode(&r));
    }

    #[test]
    fn policy_v2_manager_preparation_is_separate() {
        let mut r = policy_v2_status();
        let mut p = policy_v2_fixture();

        r.active_mode = MODE_PREPARATION;
        r.usb_state = USB_PREPARATION;
        r.learning_mode = 0;

        p.lan_source = SOURCE_UNKNOWN;
        p.lan_lanes = 0;
        p.automatic_mode = false;
        p.update_during_game = false;

        assert!(p.permits_cache_update(&r));
        assert!(!p.permits_automatic_mode(&r));

        p.usb_source = SOURCE_UNAVAILABLE;
        assert!(!p.permits_cache_update(&r));

        p.usb_source = SOURCE_VERIFIED;
        p.cache_writable = false;
        assert!(!p.permits_cache_update(&r));
    }

    #[test]
    fn policy_v2_physical_state_must_match_policy_bounds() {
        let mut r = policy_v2_status();
        let p = policy_v2_fixture();

        assert!(p.permits_cache_update(&r));

        r.max_mib = 2048;
        assert!(!p.permits_cache_update(&r));

        r.max_mib = 1024;
        r.target_mib = 128;
        assert!(!p.permits_cache_update(&r));

        r.target_mib = 256;
        r.free_bytes = UNKNOWN_U64;
        assert!(!p.permits_cache_update(&r));

        r.free_bytes = 1024;
        r.used_blocks = UNKNOWN_U32;
        assert!(!p.permits_cache_update(&r));
    }

    #[test]
    fn request_round_trip() {
        let r = status();
        let mut b = [0; MAX_BODY];

        let n = r.encode(&mut b).unwrap();

        assert_eq!(decode_request(&b[..n]), Some(r));
        assert_eq!(&b[..4], b"MCS1");

        for i in 0..n {
            assert!(decode_request(&b[..i]).is_none());
        }

        assert!(decode_request(&b[..n + 1]).is_none());
    }

    #[test]
    fn capacity_bounds() {
        let mut r = status();
        let mut b = [0; MAX_BODY];

        r.target_mib = 40961;
        assert!(r.encode(&mut b).is_none());

        r.target_mib = 128;
        assert!(r.encode(&mut b).is_none());

        r.target_mib = 2048;

        let n = r.encode(&mut b).unwrap();
        assert_eq!(decode_request(&b[..n]), Some(r));
    }

    #[test]
    fn unknown_values_stay_unknown() {
        let mut r = status();

        r.used_blocks = UNKNOWN_U32;
        r.min_mib = UNKNOWN_U32;
        r.target_mib = UNKNOWN_U32;
        r.max_mib = UNKNOWN_U32;

        let mut b = [0; MAX_BODY];
        let n = r.encode(&mut b).unwrap();

        assert_eq!(decode_request(&b[..n]), Some(r));
    }

    #[test]
    fn command_round_trip() {
        let mut r = SyncReply::idle(11, 1);

        r.command_id = 42;
        r.command = CMD_SSD_CAPACITY;
        r.lease_ms = 3000;
        r.argument = 2048;

        let b = r.encode().unwrap();

        assert_eq!(decode_reply(&b), Some(r));

        r.lease_ms = 0;
        assert!(r.encode().is_none());

        r.lease_ms = MAX_LEASE_MS + 1;
        assert!(r.encode().is_none());
    }

    #[test]
    fn idle_reply_cannot_carry_command() {
        let mut r = SyncReply::idle(11, 1);

        assert_eq!(decode_reply(&r.encode().unwrap()), Some(r));

        r.command_id = 1;
        assert!(r.encode().is_none());
    }

    #[test]
    fn invalid_ack_is_rejected() {
        let mut r = status();

        r.ack_state = ACK_DONE;

        assert!(r.encode(&mut [0; MAX_BODY]).is_none());

        r.ack_id = 42;

        assert!(r.encode(&mut [0; MAX_BODY]).is_some());
    }
}


// SSD map inventory: separate CONTROL operation. No DATA payloads.

pub const OP_SSD_INVENTORY: u32 = 12;
pub const INVENTORY_HEAD: usize = 52;
pub const INVENTORY_RECORD: usize = 16;
pub const INVENTORY_ROWS: usize = 240;
pub const INVENTORY_MAX_BLOCKS: u32 = 163840;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InventoryPage<'a> {
    pub archive: [u8; 16],
    pub session: u64,
    pub sequence: u64,
    pub epoch: u64,
    pub total: u32,
    pub start: u32,
    pub records: &'a [u8],
}

impl InventoryPage<'_> {
    pub fn valid(&self) -> bool {
        if self.session == 0
            || self.sequence == 0
            || self.epoch == 0
            || self.epoch > self.sequence
            || self.total > INVENTORY_MAX_BLOCKS
            || self.start > self.total
            || self.records.len() % INVENTORY_RECORD != 0
            || self.records.len() > INVENTORY_ROWS * INVENTORY_RECORD
        {
            return false;
        }

        let rows = (self.records.len() / INVENTORY_RECORD) as u32;

        if self.total == 0 {
            return self.start == 0 && rows == 0;
        }

        rows != 0 && rows <= self.total - self.start
    }

    pub fn end(&self) -> u32 {
        self.start + (self.records.len() / INVENTORY_RECORD) as u32
    }

    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if !self.valid() {
            return None;
        }

        let n = INVENTORY_HEAD + self.records.len();
        let b = out.get_mut(..n)?;

        b[..4].copy_from_slice(b"MSI1");
        b[4..20].copy_from_slice(&self.archive);
        b[20..28].copy_from_slice(&self.session.to_be_bytes());
        b[28..36].copy_from_slice(&self.sequence.to_be_bytes());
        b[36..44].copy_from_slice(&self.epoch.to_be_bytes());
        b[44..48].copy_from_slice(&self.total.to_be_bytes());
        b[48..52].copy_from_slice(&self.start.to_be_bytes());
        b[52..].copy_from_slice(self.records);

        Some(n)
    }
}

pub fn decode_inventory(b: &[u8]) -> Option<InventoryPage<'_>> {
    if b.len() < INVENTORY_HEAD
        || b.len() > MAX_BODY
        || &b[..4] != b"MSI1"
    {
        return None;
    }

    let page = InventoryPage {
        archive: b[4..20].try_into().ok()?,
        session: get64(b, 20)?,
        sequence: get64(b, 28)?,
        epoch: get64(b, 36)?,
        total: get32(b, 44)?,
        start: get32(b, 48)?,
        records: &b[INVENTORY_HEAD..],
    };

    page.valid().then_some(page)
}

/// Client-side progress only. Never marks a page published without an ACK.
#[derive(Default)]
pub struct InventoryCursor {
    sequence: u64,
    epoch: u64,
    total: u32,
    start: u32,
    done: bool,
}

impl InventoryCursor {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Called only after a successful CONTROL_SYNC exchange.
    pub fn report(&mut self, sequence: u64, total: u32) {
        if sequence == 0 || total > INVENTORY_MAX_BLOCKS {
            self.reset();
            return;
        }

        if sequence < self.sequence {
            return;
        }

        if self.epoch == 0 || total != self.total {
            self.epoch = sequence;
            self.total = total;
            self.start = 0;
            self.done = false;
        }

        self.sequence = sequence;
    }

    pub fn pending(&self) -> Option<(u64, u64, u32, u32)> {
        if self.epoch == 0 || self.done {
            return None;
        }

        Some((self.sequence, self.epoch, self.total, self.start))
    }

    pub fn acknowledge(&mut self, rows: u32, next: u32) -> bool {
        if self.pending().is_none()
            || rows > INVENTORY_ROWS as u32
            || (rows == 0 && self.total != 0)
            || self.start.checked_add(rows) != Some(next)
            || next > self.total
        {
            return false;
        }

        self.start = next;
        self.done = next == self.total;

        true
    }
}

#[cfg(test)]
mod inventory_tests {
    use super::*;

    #[test]
    fn inventory_wire_roundtrip_and_bounds() {
        let rows = [7u8; INVENTORY_RECORD * 2];

        let page = InventoryPage {
            archive: [4; 16],
            session: 11,
            sequence: 3,
            epoch: 1,
            total: 4,
            start: 2,
            records: &rows,
        };

        let mut b = [0; MAX_BODY];

        let n = page.encode(&mut b).unwrap();

        assert_eq!(decode_inventory(&b[..n]), Some(page));
        assert_eq!(page.end(), 4);
        assert!(decode_inventory(&b[..n - 1]).is_none());

        let mut invalid = page;
        invalid.total = 3;

        assert!(invalid.encode(&mut b).is_none());

        invalid = page;
        invalid.epoch = 4;

        assert!(invalid.encode(&mut b).is_none());
    }

    #[test]
    fn inventory_cursor_requires_exact_ack_and_restarts_on_change() {
        let mut cursor = InventoryCursor::default();

        cursor.report(3, 5);

        assert_eq!(cursor.pending(), Some((3, 3, 5, 0)));
        assert!(!cursor.acknowledge(2, 3));
        assert!(cursor.acknowledge(2, 2));

        cursor.report(4, 5);

        assert_eq!(cursor.pending(), Some((4, 3, 5, 2)));
        assert!(cursor.acknowledge(3, 5));
        assert!(cursor.pending().is_none());

        cursor.report(5, 6);

        assert_eq!(cursor.pending(), Some((5, 5, 6, 0)));

        cursor.reset();
        assert!(cursor.pending().is_none());
    }

    #[test]
    fn inventory_empty_map_requires_ack() {
        let mut cursor = InventoryCursor::default();

        cursor.report(1, 0);

        assert_eq!(cursor.pending(), Some((1, 1, 0, 0)));
        assert!(cursor.acknowledge(0, 0));
        assert!(cursor.pending().is_none());

        cursor.report(2, UNKNOWN_U32);
        assert!(cursor.pending().is_none());
    }
}


// Explicit pull-based SSD build reservation protocol.
// No automatic physical writes are authorized by an OP11 heartbeat.

pub const OP_SSD_BUILD: u32 = 13;

pub const BUILD_BEGIN: u8 = 1;
pub const BUILD_PAGE: u8 = 2;
pub const BUILD_RENEW: u8 = 3;
pub const BUILD_FINISH: u8 = 4;
pub const BUILD_CANCEL: u8 = 5;

// Read-only inspection of a fresh, reconciled preparation inventory.
// Does not grant a ticket or authorize writes.
pub const BUILD_INSPECT: u8 = 6;
pub const BUILD_SHRINK: u8 = 7;

pub const BUILD_REQUEST_LEN: usize = 49;
pub const BUILD_REPLY_HEAD: usize = 33;
pub const BUILD_PAGE_ROWS: usize = 64;
pub const BUILD_ROW_BYTES: usize = 8;
pub const BUILD_REPLY_MAX: usize =
    BUILD_REPLY_HEAD + BUILD_PAGE_ROWS * BUILD_ROW_BYTES;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildRequest {
    pub archive: [u8; 16],
    pub session: u64,
    pub sequence: u64,
    pub action: u8,
    pub ticket: u64,
    pub start: u32,
}

impl BuildRequest {
    pub fn valid(&self) -> bool {
        if self.session == 0
            || self.sequence == 0
            || self.start > INVENTORY_MAX_BLOCKS
        {
            return false;
        }

        match self.action {
            BUILD_BEGIN | BUILD_INSPECT | BUILD_SHRINK => {
                self.ticket == 0 && self.start == 0
            }

            BUILD_PAGE => self.ticket != 0,

            BUILD_RENEW | BUILD_FINISH | BUILD_CANCEL => {
                self.ticket != 0 && self.start == 0
            }

            _ => false,
        }
    }

    pub fn encode(&self) -> Option<[u8; BUILD_REQUEST_LEN]> {
        if !self.valid() {
            return None;
        }

        let mut b = [0; BUILD_REQUEST_LEN];

        b[..4].copy_from_slice(b"MSB1");
        b[4..20].copy_from_slice(&self.archive);
        b[20..28].copy_from_slice(&self.session.to_be_bytes());
        b[28..36].copy_from_slice(&self.sequence.to_be_bytes());
        b[36] = self.action;
        b[37..45].copy_from_slice(&self.ticket.to_be_bytes());
        b[45..49].copy_from_slice(&self.start.to_be_bytes());

        Some(b)
    }
}

pub fn decode_build_request(b: &[u8]) -> Option<BuildRequest> {
    if b.len() != BUILD_REQUEST_LEN || &b[..4] != b"MSB1" {
        return None;
    }

    let request = BuildRequest {
        archive: b[4..20].try_into().ok()?,
        session: get64(b, 20)?,
        sequence: get64(b, 28)?,
        action: b[36],
        ticket: get64(b, 37)?,
        start: get32(b, 45)?,
    };

    request.valid().then_some(request)
}

/// One packed source block, not decompressed game data.
pub fn decode_build_row(b: &[u8]) -> Option<(u16, u32)> {
    if b.len() != BUILD_ROW_BYTES || b[2..4] != [0; 2] {
        return None;
    }

    let volume = u16::from_be_bytes(b[..2].try_into().ok()?);
    let block = get32(b, 4)?;

    (block < 1 << 24).then_some((volume, block))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildReply<'a> {
    pub action: u8,
    pub ticket: u64,
    pub total: u32,
    pub base_used: u32,
    pub target_mib: u32,
    pub lease_ms: u32,
    pub start: u32,
    pub rows: &'a [u8],
}

impl BuildReply<'_> {
    pub fn valid(&self) -> bool {
        if self.ticket == 0
            || self.total == 0
            || self.total > INVENTORY_MAX_BLOCKS
            || self.target_mib == 0
            || self.target_mib > INVENTORY_MAX_BLOCKS / 4
            || self.base_used.checked_add(self.total)
                .is_none_or(|n| n > self.target_mib * 4)
            || self.start > self.total
            || self.rows.len() % BUILD_ROW_BYTES != 0
            || self.rows.len() > BUILD_PAGE_ROWS * BUILD_ROW_BYTES
        {
            return false;
        }

        let count = (self.rows.len() / BUILD_ROW_BYTES) as u32;

        if count > self.total - self.start {
            return false;
        }

        match self.action {
            BUILD_PAGE => {
                self.lease_ms > 0
                    && self.lease_ms <= MAX_LEASE_MS
                    && count > 0
                    && self.rows.chunks_exact(BUILD_ROW_BYTES)
                        .all(|r| decode_build_row(r).is_some())
            }

            BUILD_BEGIN | BUILD_RENEW => {
                self.lease_ms > 0
                    && self.lease_ms <= MAX_LEASE_MS
                    && self.start == 0
                    && self.rows.is_empty()
            }

            BUILD_FINISH | BUILD_CANCEL => {
                self.lease_ms == 0
                    && self.start == 0
                    && self.rows.is_empty()
            }

            _ => false,
        }
    }

    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if !self.valid() {
            return None;
        }

        let n = BUILD_REPLY_HEAD + self.rows.len();

        let b = out.get_mut(..n)?;

        b[..4].copy_from_slice(b"MSR1");
        b[4] = self.action;
        b[5..13].copy_from_slice(&self.ticket.to_be_bytes());
        b[13..17].copy_from_slice(&self.total.to_be_bytes());
        b[17..21].copy_from_slice(&self.base_used.to_be_bytes());
        b[21..25].copy_from_slice(&self.target_mib.to_be_bytes());
        b[25..29].copy_from_slice(&self.lease_ms.to_be_bytes());
        b[29..33].copy_from_slice(&self.start.to_be_bytes());
        b[33..].copy_from_slice(self.rows);

        Some(n)
    }
}

pub fn decode_build_reply(b: &[u8]) -> Option<BuildReply<'_>> {
    if b.len() < BUILD_REPLY_HEAD
        || b.len() > BUILD_REPLY_MAX
        || &b[..4] != b"MSR1"
    {
        return None;
    }

    let reply = BuildReply {
        action: b[4],
        ticket: get64(b, 5)?,
        total: get32(b, 13)?,
        base_used: get32(b, 17)?,
        target_mib: get32(b, 21)?,
        lease_ms: get32(b, 25)?,
        start: get32(b, 29)?,
        rows: &b[BUILD_REPLY_HEAD..],
    };

    reply.valid().then_some(reply)
}

#[cfg(test)]
mod build_wire_tests {
    use super::*;

    #[test]
    fn build_request_requires_valid_action_and_ticket() {
        let mut request = BuildRequest {
            archive: [7; 16],
            session: 11,
            sequence: 2,
            action: BUILD_BEGIN,
            ticket: 0,
            start: 0,
        };

        assert_eq!(
            decode_build_request(&request.encode().unwrap()),
            Some(request)
        );

        request.ticket = 1;

        assert!(request.encode().is_none());

        request.action = BUILD_PAGE;
        request.start = 64;

        assert_eq!(
            decode_build_request(&request.encode().unwrap()),
            Some(request)
        );

        request.action = BUILD_RENEW;

        assert!(request.encode().is_none());
    }

    #[test]
    fn build_reply_rejects_bad_rows_and_capacity() {
        let row = [0, 3, 0, 0, 0, 0, 0, 7];

        let mut reply = BuildReply {
            action: BUILD_PAGE,
            ticket: 5,
            total: 4,
            base_used: 2,
            target_mib: 8,
            lease_ms: 1000,
            start: 1,
            rows: &row,
        };

        let mut b = [0; BUILD_REPLY_MAX];
        let n = reply.encode(&mut b).unwrap();

        assert_eq!(decode_build_reply(&b[..n]), Some(reply));
        assert_eq!(decode_build_row(&row), Some((3, 7)));

        assert!(decode_build_reply(&b[..n - 1]).is_none());

        reply.target_mib = 1;

        assert!(reply.encode(&mut b).is_none());

        assert!(decode_build_row(&[0, 0, 1, 0, 0, 0, 0, 1]).is_none());
    }

    #[test]
    fn build_terminal_reply_cannot_carry_live_lease() {
        let mut reply = BuildReply {
            action: BUILD_FINISH,
            ticket: 5,
            total: 1,
            base_used: 0,
            target_mib: 1,
            lease_ms: 100,
            start: 0,
            rows: &[],
        };

        let mut b = [0; BUILD_REPLY_MAX];

        assert!(reply.encode(&mut b).is_none());

        reply.lease_ms = 0;

        let n = reply.encode(&mut b).unwrap();

        assert_eq!(decode_build_reply(&b[..n]), Some(reply));
    }
}


pub const PREPARATION_STATUS_LEN: usize = 20;

/// A fresh desired/resident comparison, not a build reservation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PreparationStatus {
    pub desired: u32,
    pub missing: u32,
    pub copyable: u32,
    // UNKNOWN_U32 means actual available space is unknown.
    pub room_blocks: u32,
}

impl PreparationStatus {
    pub fn valid(&self) -> bool {
        self.desired <= INVENTORY_MAX_BLOCKS
            && self.missing <= self.desired
            && self.copyable <= self.missing
            && if self.room_blocks == UNKNOWN_U32 {
                self.copyable == 0
            } else {
                self.room_blocks <= INVENTORY_MAX_BLOCKS
                    && self.copyable <= self.room_blocks
            }
    }

    pub fn encode(&self) -> Option<[u8; PREPARATION_STATUS_LEN]> {
        if !self.valid() {
            return None;
        }

        let mut b = [0; PREPARATION_STATUS_LEN];

        b[..4].copy_from_slice(b"MSP1");
        b[4..8].copy_from_slice(&self.desired.to_be_bytes());
        b[8..12].copy_from_slice(&self.missing.to_be_bytes());
        b[12..16].copy_from_slice(&self.copyable.to_be_bytes());
        b[16..20].copy_from_slice(&self.room_blocks.to_be_bytes());

        Some(b)
    }
}

pub fn decode_preparation_status(b: &[u8]) -> Option<PreparationStatus> {
    if b.len() != PREPARATION_STATUS_LEN || &b[..4] != b"MSP1" {
        return None;
    }

    let status = PreparationStatus {
        desired: get32(b, 4)?,
        missing: get32(b, 8)?,
        copyable: get32(b, 12)?,
        room_blocks: get32(b, 16)?,
    };

    status.valid().then_some(status)
}

#[cfg(test)]
mod preparation_wire_tests {
    use super::*;

    #[test]
    fn preparation_mode_has_distinct_truthful_state() {
        let mut request = SyncRequest {
            archive: [1; 16],
            session: 11,
            sequence: 1,
            ack_id: 0,
            ack_state: ACK_NONE,
            active_mode: MODE_PREPARATION,
            usb_state: USB_PREPARATION,
            learning_mode: 0,
            used_blocks: 0,
            min_mib: 64,
            target_mib: 128,
            max_mib: 256,
            free_bytes: UNKNOWN_U64,
            build_done: 0,
            build_total: 0,
            root: b"fixture",
        };

        let mut b = [0u8; MAX_BODY];

        let n = request.encode(&mut b).unwrap();

        assert_eq!(decode_request(&b[..n]), Some(request));

        request.learning_mode = 1;
        assert!(request.encode(&mut b).is_none());
        request.learning_mode = 0;

        request.usb_state = 2;
        assert!(request.encode(&mut b).is_none());

        request.usb_state = USB_PREPARATION;
        request.active_mode = 2;
        assert!(request.encode(&mut b).is_none());
    }

    #[test]
    fn preparation_inspection_is_read_only_and_bounds_checked() {
        let mut request = BuildRequest {
            archive: [1; 16],
            session: 11,
            sequence: 2,
            action: BUILD_INSPECT,
            ticket: 0,
            start: 0,
        };

        assert_eq!(
            decode_build_request(&request.encode().unwrap()),
            Some(request)
        );

        request.ticket = 1;
        assert!(request.encode().is_none());

        let mut status = PreparationStatus {
            desired: 10,
            missing: 4,
            copyable: 2,
            room_blocks: 2,
        };

        assert_eq!(
            decode_preparation_status(&status.encode().unwrap()),
            Some(status)
        );

        status.room_blocks = UNKNOWN_U32;

        assert!(status.encode().is_none());

        status.copyable = 0;

        assert_eq!(
            decode_preparation_status(&status.encode().unwrap()),
            Some(status)
        );
    }
}


// Offline-only bounded physical eviction grant.
// Rows contain an exact physical slot and its BSSD0001 record.
pub const SHRINK_MAX_ROWS: usize = 32;
pub const SHRINK_LEASE_MS: u32 = 4000;
pub const SHRINK_ROW_BYTES: usize = 20;
pub const SHRINK_REPLY_HEAD: usize = 24;
pub const SHRINK_REPLY_MAX: usize =
    SHRINK_REPLY_HEAD + SHRINK_MAX_ROWS * SHRINK_ROW_BYTES;

pub fn decode_shrink_row(
    row: &[u8],
) -> Option<(u32, [u8; INVENTORY_RECORD])> {
    if row.len() != SHRINK_ROW_BYTES {
        return None;
    }

    let slot = get32(row, 0)?;

    let record: [u8; INVENTORY_RECORD] =
        row[4..].try_into().ok()?;

    let block = u32::from_le_bytes(
        record[4..8].try_into().ok()?
    );

    let length = u32::from_le_bytes(
        record[8..12].try_into().ok()?
    );

    if slot >= INVENTORY_MAX_BLOCKS
        || record[2..4] != [0; 2]
        || block >= 1 << 24
        || !(1..=262144).contains(&length)
    {
        return None;
    }

    Some((slot, record))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShrinkGrant<'a> {
    pub sequence: u64,
    pub base_used: u32,
    pub target_mib: u32,
    pub lease_ms: u32,
    pub rows: &'a [u8],
}

impl ShrinkGrant<'_> {
    pub fn valid(&self) -> bool {
        if self.sequence == 0
            || self.base_used > INVENTORY_MAX_BLOCKS
            || !(1..=INVENTORY_MAX_BLOCKS / 4).contains(&self.target_mib)
            || self.rows.len() % SHRINK_ROW_BYTES != 0
            || self.rows.len() > SHRINK_MAX_ROWS * SHRINK_ROW_BYTES
        {
            return false;
        }

        if self.rows.is_empty() {
            return self.lease_ms == 0;
        }

        if self.lease_ms == 0 || self.lease_ms > SHRINK_LEASE_MS {
            return false;
        }

        let mut previous = self.base_used;

        for (i, row) in self.rows.chunks_exact(SHRINK_ROW_BYTES).enumerate() {
            let Some((slot, _)) = decode_shrink_row(row) else {
                return false;
            };

            if slot >= previous
                || slot >= self.base_used.saturating_sub(i as u32)
            {
                return false;
            }

            previous = slot;
        }

        true
    }

    pub fn encode(&self, out: &mut [u8]) -> Option<usize> {
        if !self.valid() {
            return None;
        }

        let n = SHRINK_REPLY_HEAD + self.rows.len();
        let b = out.get_mut(..n)?;

        b[..4].copy_from_slice(b"MSE1");
        b[4..12].copy_from_slice(&self.sequence.to_be_bytes());
        b[12..16].copy_from_slice(&self.base_used.to_be_bytes());
        b[16..20].copy_from_slice(&self.target_mib.to_be_bytes());
        b[20..24].copy_from_slice(&self.lease_ms.to_be_bytes());
        b[24..].copy_from_slice(self.rows);

        Some(n)
    }
}

pub fn decode_shrink_grant(b: &[u8]) -> Option<ShrinkGrant<'_>> {
    if b.len() < SHRINK_REPLY_HEAD
        || b.len() > SHRINK_REPLY_MAX
        || &b[..4] != b"MSE1"
    {
        return None;
    }

    let grant = ShrinkGrant {
        sequence: get64(b, 4)?,
        base_used: get32(b, 12)?,
        target_mib: get32(b, 16)?,
        lease_ms: get32(b, 20)?,
        rows: &b[SHRINK_REPLY_HEAD..],
    };

    grant.valid().then_some(grant)
}

#[cfg(test)]
mod shrink_wire_tests {
    use super::*;

    #[test]
    fn shrink_grant_requires_exact_descending_slots() {
        let mut rows = [0u8; 2 * SHRINK_ROW_BYTES];

        rows[0..4].copy_from_slice(&3u32.to_be_bytes());
        rows[12..16].copy_from_slice(&262144u32.to_le_bytes());

        rows[20..24].copy_from_slice(&1u32.to_be_bytes());
        rows[28..32].copy_from_slice(&1u32.to_le_bytes());
        rows[32..36].copy_from_slice(&262144u32.to_le_bytes());

        let grant = ShrinkGrant {
            sequence: 10,
            base_used: 4,
            target_mib: 1,
            lease_ms: SHRINK_LEASE_MS,
            rows: &rows,
        };

        let mut b = [0; SHRINK_REPLY_MAX];
        let n = grant.encode(&mut b).unwrap();

        assert_eq!(decode_shrink_grant(&b[..n]), Some(grant));

        let mut expired = grant;
        expired.lease_ms = 0;
        assert!(expired.encode(&mut b).is_none());

        let mut duplicate_rows = rows;
        duplicate_rows[20..24].copy_from_slice(&3u32.to_be_bytes());

        let duplicate = ShrinkGrant {
            rows: &duplicate_rows,
            ..grant
        };

        assert!(!duplicate.valid());
    }
}

// RC49FREE shared base I/O measurement. The same bytes are published
// locally and sent on CONTROL; neither consumer invents its own interval.
// Counts represent completed logical read windows, not physical syscalls.
pub const IO_MAGIC: &[u8; 4] = b"MIO2";
pub const SSD_GATE_UNKNOWN: u8 = 0;
pub const SSD_GATE_DISABLED: u8 = 1;
pub const SSD_GATE_OUTSIDE_GAME: u8 = 2;
pub const SSD_GATE_NEEDS_DUAL: u8 = 3;
pub const SSD_GATE_USB_NOT_READY: u8 = 4;
pub const SSD_GATE_CACHE_UNAVAILABLE: u8 = 5;
pub const SSD_GATE_WORKER_NOT_READY: u8 = 6;
pub const SSD_GATE_RESERVED: u8 = 7;
pub const SSD_GATE_WORKER_BUSY: u8 = 8;
pub const SSD_GATE_INVENTORY_PENDING: u8 = 9;
pub const SSD_GATE_NO_CONTROL_SOCKET: u8 = 10;
pub const SSD_GATE_WAITING_FOR_SERVER: u8 = 11;

pub fn is_io_snapshot(b: &[u8]) -> bool {
    b.starts_with(IO_MAGIC) || b.starts_with(b"MIO1") || b.starts_with(b"MIO3")
}

pub fn ssd_gate_reason(gate: u8) -> Option<&'static str> {
    Some(match gate {
        SSD_GATE_DISABLED => "ssd_assist_disabled",
        SSD_GATE_OUTSIDE_GAME => "outside_game_updates_only",
        SSD_GATE_NEEDS_DUAL => "requires_dual",
        SSD_GATE_USB_NOT_READY => "usb_not_ready",
        SSD_GATE_CACHE_UNAVAILABLE => "cache_not_initialized_or_unavailable",
        SSD_GATE_WORKER_NOT_READY => "copy_worker_not_ready",
        SSD_GATE_RESERVED => "local_reservation_present",
        SSD_GATE_WORKER_BUSY => "copy_worker_busy",
        SSD_GATE_INVENTORY_PENDING => "inventory_pending",
        SSD_GATE_NO_CONTROL_SOCKET => "no_control_socket",
        SSD_GATE_WAITING_FOR_SERVER => "waiting_for_server_plan",
        _ => return None,
    })
}
pub const IO_SOURCE_COUNT: usize = 3;
pub const IO_SNAPSHOT_LEN: usize = 48 + IO_SOURCE_COUNT * 72;
pub const IO_MAX_SPAN_US: u64 = 60_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoCounters {
    pub bytes: u64,
    pub reads: u64,
    pub errors: u64,
    pub latency_us: u64,
    pub peak_us: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IoRow {
    pub total: IoCounters,
    pub interval: IoCounters,
}

impl IoRow {
    pub fn from_totals(previous: IoCounters, total: IoCounters) -> Option<Self> {
        if total.peak_us < previous.peak_us {
            return None;
        }
        Some(Self {
            total,
            interval: IoCounters {
                bytes: total.bytes.checked_sub(previous.bytes)?,
                reads: total.reads.checked_sub(previous.reads)?,
                errors: total.errors.checked_sub(previous.errors)?,
                latency_us: total.latency_us.checked_sub(previous.latency_us)?,
                // Interval peak is not derivable from cumulative peaks.
                peak_us: 0,
            },
        })
    }

    fn valid(&self) -> bool {
        self.interval.bytes <= self.total.bytes
            && self.interval.reads <= self.total.reads
            && self.interval.errors <= self.total.errors
            && self.interval.latency_us <= self.total.latency_us
            && self.interval.peak_us == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IoSnapshot {
    pub archive: [u8; 16],
    pub session: u64,
    pub sample_us: u64,
    pub span_us: u64,
    pub active_mode: u8,
    pub usb_state: u8,
    /// Bit 0 LAN, bit 1 USB, bit 2 SSD. Clear means unmeasured.
    pub measured: u8,
    /// Local execution prerequisite, not a server authorization. Zero is unknown.
    pub ssd_gate: u8,
    pub rows: [IoRow; IO_SOURCE_COUNT],
}

impl IoSnapshot {
    pub fn valid(&self) -> bool {
        self.session != 0
            && self.span_us != 0
            && self.span_us <= IO_MAX_SPAN_US
            && self.sample_us >= self.span_us
            && self.sample_us >= self.session / 1000
            && self.active_mode <= 2
            && (self.usb_state <= 4 || (self.usb_state == USB_FILLER_READY && self.active_mode == 2))
            && self.measured & !7 == 0
            && self.ssd_gate <= SSD_GATE_WAITING_FOR_SERVER
            && self.rows.iter().enumerate().all(|(i, row)| {
                if self.measured & (1 << i) != 0 {
                    row.valid()
                } else {
                    *row == IoRow::default()
                }
            })
    }

    pub fn encode(&self) -> Option<[u8; IO_SNAPSHOT_LEN]> {
        if !self.valid() {
            return None;
        }
        let mut b = [0; IO_SNAPSHOT_LEN];
        b[..4].copy_from_slice(IO_MAGIC);
        b[4..20].copy_from_slice(&self.archive);
        b[20..28].copy_from_slice(&self.session.to_be_bytes());
        b[28..36].copy_from_slice(&self.sample_us.to_be_bytes());
        b[36..44].copy_from_slice(&self.span_us.to_be_bytes());
        b[44] = self.active_mode;
        b[45] = self.usb_state;
        b[46] = self.measured;
        b[47] = self.ssd_gate;
        for (i, row) in self.rows.iter().enumerate() {
            let at = 48 + i * 72;
            let fields = [
                row.total.bytes, row.total.reads, row.total.errors,
                row.total.latency_us, row.total.peak_us,
                row.interval.bytes, row.interval.reads, row.interval.errors,
                row.interval.latency_us,
            ];
            for (j, value) in fields.iter().enumerate() {
                b[at+j*8..at+(j+1)*8].copy_from_slice(&value.to_be_bytes());
            }
        }
        Some(b)
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != IO_SNAPSHOT_LEN || !is_io_snapshot(b)
            || ((&b[..4] == b"MIO1" || &b[..4] == b"MIO3") && b[47] != SSD_GATE_UNKNOWN)
        {
            return None;
        }
        let mut rows = [IoRow::default(); IO_SOURCE_COUNT];
        for (i, row) in rows.iter_mut().enumerate() {
            let at = 48 + i * 72;
            let field = |j: usize| get64(b, at + j * 8);
            *row = IoRow {
                total: IoCounters {
                    bytes: field(0)?, reads: field(1)?, errors: field(2)?,
                    latency_us: field(3)?, peak_us: field(4)?,
                },
                interval: IoCounters {
                    bytes: field(5)?, reads: field(6)?, errors: field(7)?,
                    latency_us: field(8)?, peak_us: 0,
                },
            };
        }
        let snapshot = Self {
            archive: b[4..20].try_into().ok()?,
            session: get64(b, 20)?,
            sample_us: get64(b, 28)?,
            span_us: get64(b, 36)?,
            active_mode: b[44],
            usb_state: b[45],
            measured: b[46],
            ssd_gate: b[47],
            rows,
        };
        snapshot.valid().then_some(snapshot)
    }
}

#[cfg(test)]
mod io_snapshot_tests {
    use super::*;

    #[test]
    fn io_snapshot_round_trip_and_strict_bounds() {
        let total = IoCounters {
            bytes: 4000, reads: 4, errors: 1, latency_us: 500, peak_us: 300,
        };
        let row = IoRow::from_totals(IoCounters::default(), total).unwrap();
        let s = IoSnapshot {
            archive: [42; 16],
            session: 1000,
            sample_us: 1_000_001,
            span_us: 1_000_000,
            active_mode: 2,
            usb_state: 2,
            measured: 1,
            ssd_gate: SSD_GATE_WORKER_NOT_READY,
            rows: [row, IoRow::default(), IoRow::default()],
        };
        let bytes = s.encode().unwrap();
        assert_eq!(IoSnapshot::decode(&bytes), Some(s));
        for n in 0..bytes.len() {
            assert!(IoSnapshot::decode(&bytes[..n]).is_none());
        }
        let mut bad = bytes;
        bad[47] = 255;
        assert!(IoSnapshot::decode(&bad).is_none());
        let mut legacy = bytes;
        legacy[..4].copy_from_slice(b"MIO1");
        assert!(IoSnapshot::decode(&legacy).is_none());
        legacy[47] = SSD_GATE_UNKNOWN;
        assert_eq!(IoSnapshot::decode(&legacy).unwrap().ssd_gate, SSD_GATE_UNKNOWN);
        let mut bad = s;
        bad.span_us = 0;
        assert!(bad.encode().is_none());
        let mut bad = s;
        bad.measured = 0;
        assert!(bad.encode().is_none());
        assert!(IoRow::from_totals(total, IoCounters::default()).is_none());
    }
}

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Nonblocking completion counters, with a coherent per-source capture.
/// Reset only before the measurement worker enables collection.
pub struct IoAccumulator {
    invalid: AtomicBool,
    writers: AtomicU32,
    epoch: AtomicU64,
    bytes: AtomicU64,
    reads: AtomicU64,
    errors: AtomicU64,
    latency_us: AtomicU64,
    peak_us: AtomicU64,
}

impl IoAccumulator {
    pub const fn new() -> Self {
        Self {
            invalid: AtomicBool::new(false),
            writers: AtomicU32::new(0), epoch: AtomicU64::new(0),
            bytes: AtomicU64::new(0), reads: AtomicU64::new(0),
            errors: AtomicU64::new(0), latency_us: AtomicU64::new(0),
            peak_us: AtomicU64::new(0),
        }
    }

    pub fn record(&self, bytes: u64, latency_us: u64, ok: bool) {
        self.writers.fetch_add(1, Ordering::SeqCst);
        if ok {
            self.bytes.fetch_add(bytes, Ordering::Relaxed);
            self.reads.fetch_add(1, Ordering::Relaxed);
            self.latency_us.fetch_add(latency_us, Ordering::Relaxed);
            self.peak_us.fetch_max(latency_us, Ordering::Relaxed);
        } else {
            // Failed final read windows, not the number of replica attempts.
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.writers.fetch_sub(1, Ordering::SeqCst);
    }

    pub fn invalidate(&self) {
        self.invalid.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.invalid.store(false, Ordering::SeqCst);
        for counter in [&self.epoch, &self.bytes, &self.reads, &self.errors,
                        &self.latency_us, &self.peak_us] {
            counter.store(0, Ordering::SeqCst);
        }
    }

    pub fn snapshot(&self) -> Option<IoCounters> {
        if self.invalid.load(Ordering::SeqCst) {
            return None;
        }
        for _ in 0..4 {
            let epoch = self.epoch.load(Ordering::SeqCst);
            if self.writers.load(Ordering::SeqCst) != 0 {
                continue;
            }
            let counters = IoCounters {
                bytes: self.bytes.load(Ordering::Relaxed),
                reads: self.reads.load(Ordering::Relaxed),
                errors: self.errors.load(Ordering::Relaxed),
                latency_us: self.latency_us.load(Ordering::Relaxed),
                peak_us: self.peak_us.load(Ordering::Relaxed),
            };
            core::sync::atomic::fence(Ordering::SeqCst);
            if self.writers.load(Ordering::SeqCst) == 0
                && self.epoch.load(Ordering::SeqCst) == epoch
                && !self.invalid.load(Ordering::SeqCst)
            {
                return Some(counters);
            }
        }
        None
    }
}

#[cfg(test)]
mod io_counter_tests {
    use super::*;
    #[test]
    fn completion_counter_records_success_and_error_without_faking_bytes() {
        let c = IoAccumulator::new();
        c.record(1000, 50, true);
        c.record(4000, 90, false);
        c.record(2000, 20, true);
        assert_eq!(c.snapshot(), Some(IoCounters {
            bytes: 3000, reads: 2, errors: 1, latency_us: 70, peak_us: 50,
        }));
        c.invalidate();
        assert_eq!(c.snapshot(), None);
        c.reset();
        assert_eq!(c.snapshot(), Some(IoCounters::default()));
    }
}


#[cfg(test)]
mod reader_limits_wire_tests {
    use super::*;

    #[test]
    fn all_reader_limit_combinations() {
        for lan in 1..=4 {
            for ssd in 1..=4 {
                let argument = encode_reader_limits(lan, ssd).unwrap();

                assert_eq!(
                    decode_reader_limits(argument),
                    Some((lan, ssd))
                );

                let reply = SyncReply {
                    session: 11,
                    sequence: 1,
                    command_id: 1,
                    lease_ms: 3000,
                    command: CMD_READER_LIMITS,
                    argument,
                };

                let bytes = reply.encode().unwrap();
                assert_eq!(bytes.len(), REPLY_LEN);
                assert_eq!(decode_reply(&bytes), Some(reply));
            }
        }
    }

    #[test]
    fn invalid_reader_limits_are_rejected() {
        for argument in [
            0, 0x0004, 0x0400, 0x0504,
            0x0405, 0x010404, u64::MAX
        ] {
            assert!(decode_reader_limits(argument).is_none());
        }

        assert!(encode_reader_limits(0, 4).is_none());
        assert!(encode_reader_limits(4, 0).is_none());
        assert!(encode_reader_limits(5, 4).is_none());
        assert!(encode_reader_limits(4, 5).is_none());
    }

    #[test]
    fn reader_command_executes_only_once() {
        let mut cursor = ClientCursor::default();
        assert_eq!(cursor.advance(), Some(1));

        let reply = SyncReply {
            session: 11,
            sequence: 1,
            command_id: 1,
            lease_ms: 3000,
            command: CMD_READER_LIMITS,
            argument: 0x0203,
        };

        let mut calls = 0;

        for _ in 0..2 {
            assert!(cursor.observe_with(
                11, &reply, |command, argument| {
                    calls += 1;
                    assert_eq!(command, CMD_READER_LIMITS);
                    assert_eq!(
                        decode_reader_limits(argument),
                        Some((2, 3))
                    );
                    ACK_DONE
                }
            ));
        }

        assert_eq!(calls, 1);
        assert_eq!(cursor.ack(), (1, ACK_DONE));
    }
}


/// Reader scheduling limits, not instantaneous I/O activity.
/// Reserved for a future negotiated CONTROL extension.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReaderStatus {
    pub lan_requested: u8,
    pub ssd_requested: u8,
    pub lan_available: u8,
    pub ssd_available: u8,
    pub lan_effective: u8,
    pub ssd_effective: u8,
}

impl ReaderStatus {
    pub fn valid(&self) -> bool {
        (1..=4).contains(&self.lan_requested)
            && (1..=4).contains(&self.ssd_requested)
            && self.lan_available <= 4
            && self.ssd_available <= 4
            && self.lan_effective
                == self.lan_requested.min(self.lan_available)
            && self.ssd_effective
                == self.ssd_requested.min(self.ssd_available)
    }

    pub fn encode(&self) -> Option<[u8; 6]> {
        self.valid().then_some([
            self.lan_requested,
            self.ssd_requested,
            self.lan_available,
            self.ssd_available,
            self.lan_effective,
            self.ssd_effective,
        ])
    }

    pub fn decode(b: &[u8]) -> Option<Self> {
        if b.len() != 6 {
            return None;
        }

        let status = Self {
            lan_requested: b[0],
            ssd_requested: b[1],
            lan_available: b[2],
            ssd_available: b[3],
            lan_effective: b[4],
            ssd_effective: b[5],
        };

        status.valid().then_some(status)
    }
}

#[cfg(test)]
mod reader_status_tests {
    use super::*;

    #[test]
    fn all_reader_capacity_combinations() {
        for lan in 1u8..=4 {
            for ssd in 1u8..=4 {
                for la in 0u8..=4 {
                    for sa in 0u8..=4 {
                        let status = ReaderStatus {
                            lan_requested: lan,
                            ssd_requested: ssd,
                            lan_available: la,
                            ssd_available: sa,
                            lan_effective: lan.min(la),
                            ssd_effective: ssd.min(sa),
                        };

                        let bytes = status.encode().unwrap();

                        assert_eq!(
                            ReaderStatus::decode(&bytes),
                            Some(status)
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn rejects_invalid_reader_status() {
        for bytes in [
            [0, 4, 4, 4, 0, 4],
            [4, 5, 4, 4, 4, 4],
            [4, 4, 5, 4, 4, 4],
            [2, 4, 4, 4, 4, 4],
            [4, 4, 4, 0, 4, 1],
        ] {
            assert!(ReaderStatus::decode(&bytes).is_none());
        }

        assert!(ReaderStatus::decode(&[4; 5]).is_none());
        assert!(ReaderStatus::decode(&[4; 7]).is_none());
    }
}

#[cfg(test)]
mod source_roles_tests {
    use super::*;
    #[test]
    fn all_roles_round_trip() {
        for argument in 0..=7 {
            let (r, f, s) = decode_source_roles(argument).unwrap();
            assert_eq!(encode_source_roles(r, f, s), argument);
            let reply = SyncReply {
                session: 11, sequence: 1, command_id: 1, lease_ms: 3000,
                command: CMD_SOURCE_ROLES, argument,
            };
            assert_eq!(decode_reply(&reply.encode().unwrap()), Some(reply));
        }
        for argument in [8, 255, u64::MAX] {
            assert!(decode_source_roles(argument).is_none());
        }
    }
}

#[cfg(test)]
mod engine_tuning_tests {
    use super::*;
    #[test]
    fn all_valid_reader_counts_and_sizes_roundtrip() {
        for lan in 1..=4 { for ssd in 1..=4 { for usb in 1..=4 {
            for min in USB_BATCH_MIB { for initial in USB_BATCH_MIB { for max in USB_BATCH_MIB { for batch_windows in USB_BATCH_WINDOWS {
                let v = EngineTuning { lan, ssd, usb, usb_reader: true, usb_filler: false,
                    ssd_assist: true, adaptive: true, min_mib:min, initial_mib:initial, max_mib:max, batch_windows };
                if min <= initial && initial <= max {
                    assert_eq!(EngineTuning::decode(v.encode().unwrap()), Some(v));
                } else { assert!(v.encode().is_none()); }
            }}}}
        }}}
        assert!(EngineTuning::decode(1 << 16).is_none());
        assert!(EngineTuning::decode(1 << 31 | 1 << 30).is_none());
        assert!(EngineTuning::decode(1 << 31 | 15 << 10).is_none());
    }
    #[test]
    fn status_rejects_impossible_assignment() {
        let requested = EngineTuning::decode(0xffff).unwrap();
        let mut status = EngineStatus { requested, lan:4, ssd:3, usb:3, capacity:10 };
        assert_eq!(EngineStatus::decode(&status.encode().unwrap()), Some(status));
        status.usb=4;
        assert!(status.encode().is_none());
        status.usb=3;
        status.lan=0;
        assert!(status.encode().is_none());
    }
}


#[cfg(test)]
mod multi_usb_tests {
    use super::*;
    #[test]
    fn multi_status_wire_is_not_legacy_ssd_status() {
        let a=EngineTuning{lan:2,ssd:1,usb:2,usb_reader:true,usb_filler:false,ssd_assist:false,
            adaptive:false,min_mib:4,initial_mib:24,max_mib:32,batch_windows:24};
        let b=EngineTuning{usb:3,initial_mib:12,max_mib:16,batch_windows:8,adaptive:true,..a};
        let status=MultiStatus{requested:MultiTuning{usb:[a,b],lan_batch_mib:4,lan_batch_windows:16},assigned:[2,2,3],capacity:10,present:3,healthy:3};
        let r=SyncRequest{archive:[7;16],session:11,sequence:1,ack_id:0,ack_state:ACK_NONE,
            active_mode:2,usb_state:2,learning_mode:0,used_blocks:UNKNOWN_U32,
            min_mib:UNKNOWN_U32,target_mib:UNKNOWN_U32,max_mib:UNKNOWN_U32,
            free_bytes:UNKNOWN_U64,build_done:0,build_total:0,root:b"fixture"};
        let policy=PolicySnapshot{ssd_enabled:false,update_during_game:false,automatic_mode:false,
            cache_writable:false,lan_source:SOURCE_UNKNOWN,usb_source:SOURCE_UNKNOWN,
            lan_lanes:2,usb_adaptive:SETTING_UNKNOWN,min_mib:UNKNOWN_U32,initial_mib:UNKNOWN_U32,max_mib:UNKNOWN_U32};
        let mut bytes=[0;MAX_BODY];
        let n=r.encode_with_multi(&policy,&status,&mut bytes).unwrap();
        assert_eq!(decode_policy_request(&bytes[..n]),Some((r,policy)));
        assert_eq!(decode_multi_status(&bytes[..n]),Some(status));
        assert!(decode_engine_status(&bytes[..n]).is_none());
        for len in 0..n{assert!(decode_multi_status(&bytes[..len]).is_none());}
        bytes[n-1]=1; // source 2 cannot be assigned after loss of health
        assert!(decode_multi_status(&bytes[..n]).is_none());
    }
    #[test]
    fn two_independent_usb_words() {
        let a=EngineTuning{lan:2,ssd:1,usb:4,usb_reader:true,usb_filler:false,ssd_assist:false,
            adaptive:false,min_mib:4,initial_mib:24,max_mib:32,batch_windows:24};
        let b=EngineTuning{usb:3,initial_mib:12,max_mib:16,batch_windows:8,adaptive:true,..a};
        for x in USB_BATCH_WINDOWS {
            for y in USB_BATCH_WINDOWS {
                for windows in [1,2,4,8,16,32] {
                    let v=MultiTuning{usb:[EngineTuning{batch_windows:x,..a},EngineTuning{batch_windows:y,..b}],
                        lan_batch_mib:4,lan_batch_windows:windows};
                    assert_eq!(MultiTuning::decode(v.encode().unwrap()),Some(v));
                }
            }
        }
        let m=MultiTuning{usb:[a,b],lan_batch_mib:4,lan_batch_windows:16};
        assert_eq!(MultiTuning::decode(m.encode().unwrap()),Some(m));
        let status=MultiStatus{requested:m,assigned:[2,4,3],capacity:10,present:3,healthy:3};
        assert_eq!(MultiStatus::decode(&status.encode().unwrap()),Some(status));
        assert!(MultiStatus{healthy:1,..status}.encode().is_none());
        assert!(MultiTuning{usb:[a,EngineTuning{ssd_assist:true,..b}],..m}.encode().is_none());
    }
}
