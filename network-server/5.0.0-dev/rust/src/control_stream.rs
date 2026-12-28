// SPDX-License-Identifier: GPL-3.0-or-later
//! MTS1 CONTROL stream. One connection-scoped session announcement, followed
//! by individually framed raw records. No reply is sent for a record.
//! First migration stage: translate on the SERVER to the existing MTL3
//! analysis input. The legacy DATA and OP9 wire formats are unchanged.

use crate::protocol::{MAX_PATH, Request};
use crate::telemetry_decode;
use std::io;

pub const OP_STREAM_OPEN: u32 = 14;
pub const OP_STREAM_RECORD: u32 = 15;
pub const MAX_ROOT: usize = MAX_PATH - (40 + 1 + 3 + 32 + 56 + 1);
const PREFIX: usize = 17; // type, stream sequence, producer drop counter
const READ: usize = 60; // two timestamps, range, source, dispatch, name length follows
const KIND_READ: u8 = 1;
const KIND_WAIT: u8 = 2;
const KIND_TICK: u8 = 3;
const KIND_USB_DIAGNOSTIC: u8 = 4;
const USB_DIAGNOSTIC_BODY: usize = 136;
pub(crate) const USB_DIAGNOSTIC_MAGIC: &[u8; 4] = b"MUD1";
pub(crate) const USB_DIAGNOSTIC_LIMIT: usize = 64;

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "Invalid CONTROL stream record")
}

fn take<const N: usize>(data: &[u8], offset: usize) -> io::Result<[u8; N]> {
    data.get(offset..offset.checked_add(N).ok_or_else(invalid)?)
        .ok_or_else(invalid)?
        .try_into()
        .map_err(|_| invalid())
}


/// Internal, validated CONTROL-only diagnostic. It never becomes a read event.
#[derive(Debug, Clone)]
pub(crate) struct UsbDiagnostic {
    pub archive: [u8; 16],
    pub session: u64,
    pub stage: u8,
    volume: Option<u16>,
    offset: Option<u64>,
    errno: Option<i32>,
    sample_us: Option<u64>,
    stamps: Option<([u64; 7], [u64; 7])>,
    received: std::time::Instant,
}
impl UsbDiagnostic {
    pub(crate) fn decode_internal(p: &[u8]) -> io::Result<Self> {
        if p.len()!=28+USB_DIAGNOSTIC_BODY || p.get(..4)!=Some(USB_DIAGNOSTIC_MAGIC.as_slice()) {
            return Err(invalid());
        }
        let archive=take(p,4)?;
        let session=u64::from_be_bytes(take(p,20)?);
        let b=&p[28..];
        let stage=b[0];
        let flags=b[1];
        let volume=u16::from_be_bytes(take(b,2)?);
        let errno=i32::from_be_bytes(take(b,4)?);
        let sample_us=u64::from_be_bytes(take(b,8)?);
        let offset=u64::from_be_bytes(take(b,16)?);
        if session==0 || !(1..=18).contains(&stage) || flags&!3!=0
            || (stage==13)!=(flags&2!=0) || (flags&1==0 && errno!=0)
            || (flags&2==0 && b[24..].iter().any(|&v|v!=0))
        {
            return Err(invalid());
        }
        let mut expected=[0u64;7];
        let mut actual=[0u64;7];
        let stamps=if flags&2!=0 {
            for i in 0..7 {
                expected[i]=u64::from_be_bytes(take(b,24+i*8)?);
                actual[i]=u64::from_be_bytes(take(b,80+i*8)?);
            }
            if expected==actual {return Err(invalid());}
            Some((expected,actual))
        }else{None};
        Ok(Self {
            archive,session,stage,
            volume:(volume!=u16::MAX).then_some(volume),
            offset:(offset!=u64::MAX).then_some(offset),
            errno:(flags&1!=0).then_some(errno),
            sample_us:(sample_us!=0).then_some(sample_us),
            stamps,received:std::time::Instant::now(),
        })
    }

    pub(crate) fn same_observation(&self,other:&Self)->bool {
        self.archive==other.archive && self.session==other.session && self.stage==other.stage
    }

    pub(crate) fn summary(&self)->serde_json::Value {
        let stage=match self.stage {
            1=>"index missing",2=>"replica plan open",3=>"replica plan read",
            4=>"replica plan identity",5=>"replica plan geometry",6=>"replica plan stat/size",
            7=>"volume/range",8=>"replica root",9=>"staged file stamp",10=>"descriptor budget",
            11=>"volume open",12=>"volume fstat/size",13=>"volume stamp mismatch",
            14=>"volume header read",15=>"volume header invalid",
            16=>"payload preadv",17=>"payload pread",18=>"USB previously disabled",
            _=>"invalid stage",
        };
        let stamps=self.stamps.map(|(expected,actual)|{
            ["size","dev","ino","mtime_sec","mtime_nsec","ctime_sec","ctime_nsec"]
                .into_iter().enumerate().map(|(i,name)|serde_json::json!({
                    "field": name,"expected":expected[i].to_string(),
                    "actual":actual[i].to_string(),"matches":expected[i]==actual[i]
                })).collect::<Vec<_>>()
        });
        // Use decimal strings for raw 64-bit values (JS cannot represent all
        // integers exactly). No unknown errno, time, offset or stamp is zero-filled.
        serde_json::json!({
            "archive": self.archive.iter().map(|v|format!("{v:02x}")).collect::<Vec<_>>().join(""),
            "session":self.session.to_string(),"stage_code":self.stage,"stage":stage,
            "volume":self.volume,"offset":self.offset.map(|v|v.to_string()),
            "errno":self.errno,"sample_us":self.sample_us.map(|v|v.to_string()),
            "age_ms":self.received.elapsed().as_millis() as u64,
            "stamps":stamps,
        })
    }
}

pub(crate) struct Session {
    archive: [u8; 16],
    session: u64,
    root: Vec<u8>,
    last_seq: Option<u64>,
    last_dropped: u64,
    usb_diagnostics: bool,
}

impl Session {
    pub(crate) fn open(request: &Request) -> io::Result<Self> {
        let b = &request.payload;
        if request.op != OP_STREAM_OPEN || request.length != 0 || request.offset != 0
            || b.len() < 30 || !matches!(b.get(..4), Some(v) if v==b"MTS1" || v==b"MTS2")
        {
            return Err(invalid());
        }
        let archive = take(b, 4)?;
        let session = u64::from_be_bytes(take(b, 20)?);
        let root_len = usize::from(u16::from_be_bytes(take(b, 28)?));
        if session == 0 || root_len > MAX_ROOT || b.len() != 30 + root_len {
            return Err(invalid());
        }
        Ok(Self {
            archive, session, root: b[30..].to_vec(), last_seq: None, last_dropped: 0,
            usb_diagnostics: &b[..4]==b"MTS2",
        })
    }

    pub(crate) fn archive(&self) -> &[u8; 16] { &self.archive }
    pub(crate) fn id(&self) -> u64 { self.session }
    pub(crate) fn root(&self) -> &[u8] { &self.root }

    /// Convert one raw wire record to the old analysis input on the server.
    /// No client-side throughput/latency calculation is required. Tick and
    /// wait records have zero read events, never fictitious zero-byte reads.
    pub(crate) fn decode(&mut self, r: &Request) -> io::Result<Vec<u8>> {
        let p = &r.payload;
        if r.op != OP_STREAM_RECORD || r.offset != 0 || r.length != 0
            || r.id != 0 || p.len() < PREFIX
        {
            return Err(invalid());
        }
        let seq = u64::from_be_bytes(take(p, 1)?);
        let dropped = u64::from_be_bytes(take(p, 9)?);
        if seq == 0 || self.last_seq.is_some_and(|last| last.checked_add(1) != Some(seq))
            || dropped < self.last_dropped
        {
            return Err(invalid());
        }
        let b = &p[PREFIX..];
        if p[0]==KIND_USB_DIAGNOSTIC {
            if !self.usb_diagnostics || b.len()!=USB_DIAGNOSTIC_BODY {return Err(invalid());}
            let mut out=Vec::with_capacity(28+USB_DIAGNOSTIC_BODY);
            out.extend_from_slice(USB_DIAGNOSTIC_MAGIC);
            out.extend_from_slice(&self.archive);
            out.extend_from_slice(&self.session.to_be_bytes());
            out.extend_from_slice(b);
            UsbDiagnostic::decode_internal(&out)?;
            self.last_seq=Some(seq);
            self.last_dropped=dropped;
            return Ok(out);
        }
        let count = (p[0] == KIND_READ) as u16;
        let mut out = Vec::with_capacity(40 + self.root.len() + 128);
        // MTS3 is an INTERNAL analysis marker, never a PS5 wire packet.
        out.extend_from_slice(b"MTS3");
        out.extend_from_slice(&self.archive);
        out.extend_from_slice(&self.session.to_be_bytes());
        out.extend_from_slice(&dropped.to_be_bytes());
        out.extend_from_slice(&(self.root.len() as u16).to_be_bytes());
        out.extend_from_slice(&count.to_be_bytes());
        out.extend_from_slice(&self.root);
        out.push(count as u8);
        match p[0] {
            KIND_READ => {
                if b.len() < READ + 1 {
                    return Err(invalid());
                }
                let started = u64::from_be_bytes(take(b, 0)?);
                let ended = u64::from_be_bytes(take(b, 8)?);
                let offset = u64::from_be_bytes(take(b, 16)?);
                let length = u32::from_be_bytes(take(b, 24)?);
                let duration = ended.checked_sub(started).ok_or_else(invalid)?;
                let latency = u32::try_from(duration).map_err(|_| invalid())?;
                let name_len = usize::from(b[READ]);
                if started == 0 || length == 0 || offset.checked_add(u64::from(length)).is_none()
                    || !matches!(b[30], 1..=3) || b[31] > 1
                    || name_len == 0 || name_len > telemetry_decode::MAX_NAME
                    || b.len() != READ + 1 + name_len
                {
                    return Err(invalid());
                }
                out.extend_from_slice(&b[28..30]); // volume id
                out.push(name_len as u8);
                out.extend_from_slice(&b[READ+1..]);
                // Server computes elapsed time from the two actual timestamps.
                out.extend_from_slice(&ended.to_be_bytes());
                out.extend_from_slice(&offset.to_be_bytes());
                out.extend_from_slice(&length.to_be_bytes());
                out.extend_from_slice(&latency.to_be_bytes());
                out.extend_from_slice(&b[28..READ]); // source, status, dispatch
                out.push(0);
            }
            KIND_WAIT => {
                if b.len() != 56 { return Err(invalid()); }
                out.push(2);
                out.extend_from_slice(b);
            }
            KIND_TICK => {
                if b.len() != 8 || u64::from_be_bytes(take(b, 0)?) == 0 {
                    return Err(invalid());
                }
                out.push(0);
            }
            _ => return Err(invalid()),
        }
        // Keep the existing decoder's range/timing checks as a second boundary.
        telemetry_decode::decode(&out).map_err(|_| invalid())?;
        self.last_seq = Some(seq);
        self.last_dropped = dropped;
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn diagnostic_wire(seq:u64)->Vec<u8> {
        let mut wire=vec![KIND_USB_DIAGNOSTIC];
        wire.extend_from_slice(&seq.to_be_bytes());
        wire.extend_from_slice(&0u64.to_be_bytes());
        wire.extend_from_slice(&[13,2,0,9]);
        wire.extend_from_slice(&0i32.to_be_bytes());
        wire.extend_from_slice(&1234u64.to_be_bytes());
        wire.extend_from_slice(&262144u64.to_be_bytes());
        for v in [1u64,2,3,4,5,6,7,1,2,u64::MAX-1,4,5,6,7] {
            wire.extend_from_slice(&v.to_be_bytes());
        }
        assert_eq!(wire.len(),153);
        wire
    }

    pub(crate) fn diagnostic_internal()->Vec<u8> {
        let mut op=open_request();
        op.payload[..4].copy_from_slice(b"MTS2");
        Session::open(&op).unwrap().decode(&request(OP_STREAM_RECORD,diagnostic_wire(1))).unwrap()
    }

    #[test]
    fn diagnostic_requires_mts2_and_preserves_exact_stamp() {
        let mut legacy=Session::open(&open_request()).unwrap();
        assert!(legacy.decode(&request(OP_STREAM_RECORD,diagnostic_wire(1))).is_err());
        let internal=diagnostic_internal();
        let d=UsbDiagnostic::decode_internal(&internal).unwrap();
        let summary=d.summary();
        assert_eq!(summary["stage_code"],13);
        assert!(summary["errno"].is_null());
        assert_eq!(summary["volume"],9);
        assert_eq!(summary["offset"],"262144");
        assert_eq!(summary["stamps"][2]["field"],"ino");
        assert_eq!(summary["stamps"][2]["expected"],"3");
        assert_eq!(summary["stamps"][2]["actual"],serde_json::json!((u64::MAX-1).to_string()));
        assert_eq!(summary["stamps"][2]["matches"],false);
        assert!(telemetry_decode::decode(&internal).is_err());
        let mut malformed=internal.clone();
        malformed[29]=0; // stamp stage must have real stamps
        assert!(UsbDiagnostic::decode_internal(&malformed).is_err());
    }

    fn request(op: u32, payload: Vec<u8>) -> Request {
        Request { op, id: 0, offset: 0, length: 0, payload }
    }
    pub(crate) fn open_request() -> Request {
        let mut p = b"MTS1".to_vec();
        p.extend_from_slice(&[42;16]);
        p.extend_from_slice(&123u64.to_be_bytes());
        p.extend_from_slice(&4u16.to_be_bytes());
        p.extend_from_slice(b"root");
        request(OP_STREAM_OPEN, p)
    }
    pub(crate) fn read_request(seq: u64, source: u8) -> Request {
        let mut p = vec![KIND_READ];
        p.extend_from_slice(&seq.to_be_bytes());
        p.extend_from_slice(&7u64.to_be_bytes());
        p.extend_from_slice(&1000u64.to_be_bytes());
        p.extend_from_slice(&1400u64.to_be_bytes());
        p.extend_from_slice(&262144u64.to_be_bytes());
        p.extend_from_slice(&4096u32.to_be_bytes());
        p.extend_from_slice(&9u16.to_be_bytes());
        p.extend_from_slice(&[source,1]);
        p.extend_from_slice(&77u64.to_be_bytes());
        p.extend_from_slice(&800u64.to_be_bytes());
        p.extend_from_slice(&900u64.to_be_bytes());
        p.extend_from_slice(&[0,3,0,2]);
        p.push(8);
        p.extend_from_slice(b"data.pak");
        request(OP_STREAM_RECORD, p)
    }
    #[test]
    fn raw_read_calculates_only_on_server() {
        let mut s = Session::open(&open_request()).unwrap();
        for (i, source) in [telemetry_decode::Source::Lan,telemetry_decode::Source::Usb,
                            telemetry_decode::Source::Ssd].into_iter().enumerate() {
            let b=telemetry_decode::decode(&s.decode(&read_request(i as u64+1,i as u8+1)).unwrap()).unwrap();
            assert_eq!(b.dropped,7);
            let e=&b.events[0];
            assert_eq!(e.source,source);
            assert_eq!((e.length,e.end_us,e.latency_us),(4096,1400,400));
            assert_eq!(e.timing.unwrap().queue_us(),Some(100));
        }
    }
    #[test]
    fn reject_bad_source_length_sequence_and_reversed_time() {
        let mut s=Session::open(&open_request()).unwrap();
        assert!(s.decode(&read_request(1,4)).is_err());
        let mut r=read_request(1,1);
        r.payload[25..33].copy_from_slice(&999u64.to_be_bytes());
        assert!(s.decode(&r).is_err());
        let mut r=read_request(1,1); r.payload.pop();
        assert!(s.decode(&r).is_err());
        s.decode(&read_request(1,1)).unwrap();
        assert!(s.decode(&read_request(1,1)).is_err());
        assert!(s.decode(&read_request(3,1)).is_err());
        assert!(s.decode(&read_request(2,1)).is_ok());
    }
    #[test]
    fn decoded_stream_reaches_live_rust_calculation_with_learning_off() {
        let mut s = Session::open(&open_request()).unwrap();
        let mut live = crate::live_telemetry::LiveTelemetry::new(crate::config::TelemetryMode::Off);
        for source in 1..=3u8 {
            live.process(&s.decode(&read_request(u64::from(source),source)).unwrap()).unwrap();
        }
        assert_eq!(live.stats().stream_records,3);
        assert_eq!(live.stats().stream_read_events,3);
        assert_eq!(live.stats().usb.bytes,4096);
        assert_eq!(live.stats().usb.average_latency_us(),Some(400));
        assert_eq!(live.learned_blocks(),0);
    }
    #[test]
    fn tick_is_not_a_read() {
        let mut s=Session::open(&open_request()).unwrap();
        let mut p=vec![KIND_TICK];
        p.extend_from_slice(&1u64.to_be_bytes());
        p.extend_from_slice(&0u64.to_be_bytes());
        p.extend_from_slice(&2000u64.to_be_bytes());
        let b=telemetry_decode::decode(&s.decode(&request(OP_STREAM_RECORD,p)).unwrap()).unwrap();
        assert!(b.events.is_empty());
    }
}
