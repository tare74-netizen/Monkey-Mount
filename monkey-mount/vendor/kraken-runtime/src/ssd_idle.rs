//! Bounded title-specific preparation queue.
//! No filesystem or network I/O in game activity callbacks.

use crate::ssd_control::Bounds;
use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, VecDeque},
    io,
    net::{Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::Mutex,
    time::{Duration, Instant},
};

const MAX_PENDING: usize = 128;

// The server expires inactive CONTROL sessions after five seconds.
// Allow an additional second before handing preparation to another
// title or attempting preparation after observed gameplay stops.
const COOLDOWN: Duration = Duration::from_secs(6);

fn error(message: &str) -> io::Error {
    io::Error::other(message)
}

fn valid_title(title: &str) -> bool {
    title.len() == 9
        && title.starts_with("PPSA")
        && title.as_bytes()[4..].iter().all(u8::is_ascii_digit)
}

#[derive(Clone, Debug)]
pub(crate) struct Job {
    pub(crate) title: String,
    pub(crate) reason: &'static str,
    ready_at: Instant,
}

struct Queue {
    known: BTreeSet<String>,
    pending: VecDeque<Job>,
    active: Option<(Job, u32, u32)>,
    drain_requested: bool,
    last: Option<Value>,
    next_at: Option<Instant>,
    seeded: bool,
    deferred_count: u64,
    deferred_usb: BTreeSet<String>,
    usb_sources: BTreeSet<(String, PathBuf)>,
    active_usb_arrivals: BTreeSet<PathBuf>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            known: BTreeSet::new(),
            pending: VecDeque::new(),
            active: None,
            drain_requested: false,
            last: None,
            next_at: None,
            seeded: false,
            deferred_count: 0,
            deferred_usb: BTreeSet::new(),
            usb_sources: BTreeSet::new(),
            active_usb_arrivals: BTreeSet::new(),
        }
    }

    fn enqueue(
        &mut self,
        title: &str,
        reason: &'static str,
        now: Instant,
    ) -> bool {
        if !valid_title(title) {
            return false;
        }

        // Promote a requested title if it is already waiting.
        if let Some(position) = self.pending.iter()
            .position(|job| job.title == title)
        {
            if reason == "startup" {
                return true;
            }

            self.pending.remove(position);
        }

        if self.pending.len() >= MAX_PENDING {
            // Explicit and recently closed titles take precedence
            // over speculative startup preparation.
            if reason != "startup" {
                if let Some(i) = self.pending.iter()
                    .rposition(|job| job.reason == "startup")
                {
                    self.pending.remove(i);
                    self.deferred_count =
                        self.deferred_count.saturating_add(1);
                } else {
                    self.deferred_count =
                        self.deferred_count.saturating_add(1);
                    return false;
                }
            } else {
                self.deferred_count =
                    self.deferred_count.saturating_add(1);
                return false;
            }
        }

        let ready_at = if matches!(reason, "closed" | "resume") {
            now + COOLDOWN
        } else {
            now
        };

        let job = Job {
            title: title.to_owned(),
            reason,
            ready_at,
        };

        if reason == "startup" {
            self.pending.push_back(job);
        } else {
            self.pending.push_front(job);
        }

        true
    }

    fn registered(
        &mut self,
        titles: &[String],
        enabled: bool,
        now: Instant,
    ) {
        self.known = titles.iter()
            .filter(|title| valid_title(title))
            .cloned()
            .collect();

        self.pending.retain(|job| self.known.contains(&job.title));
        self.deferred_usb.retain(|title| self.known.contains(title));
        self.usb_sources.retain(|(title, _)| self.known.contains(title));

        if !self.seeded && enabled {
            self.seeded = true;

            let titles: Vec<_> = self.known.iter().cloned().collect();

            for title in titles {
                self.enqueue(&title, "startup", now);
            }
        }
    }

    fn usb_sources(&mut self, sources: BTreeSet<(String, PathBuf)>, now: Instant) {
        let sources: BTreeSet<_> = sources.into_iter()
            .filter(|(title, _)| self.known.contains(title))
            .collect();
        // Remember arrivals during the current preparation until its
        // result is known. A vanished candidate must not trigger a retry.
        if let Some((job, _, _)) = self.active.as_ref() {
            self.active_usb_arrivals.retain(|path| {
                sources.contains(&(job.title.clone(), path.clone()))
            });
            self.active_usb_arrivals.extend(
                sources.difference(&self.usb_sources)
                    .filter(|(title, _)| title == &job.title)
                    .map(|(_, path)| path.clone()),
            );
        }
        let arrived: BTreeSet<_> = sources.difference(&self.usb_sources)
            .map(|(title, _)| title.clone())
            .filter(|title| self.deferred_usb.contains(title))
            .collect();
        self.usb_sources = sources;

        for title in arrived {
            if self.enqueue(&title, "usb-arrived", now) {
                self.deferred_usb.remove(&title);
            }
        }
    }

    fn take(&mut self, now: Instant) -> Option<Job> {
        if self.active.is_some()
            || self.next_at.is_some_and(|at| now < at)
        {
            return None;
        }

        let position = self.pending.iter()
            .position(|job| now >= job.ready_at)?;

        let job = self.pending.remove(position)?;

        self.deferred_usb.remove(&job.title);
        self.active_usb_arrivals.clear();
        self.drain_requested = false;
        self.active = Some((job.clone(), 0, 0));

        Some(job)
    }

    fn request_drain(&mut self) -> bool {
        if self.active.is_some() {
            self.drain_requested = true;
            false
        } else {
            true
        }
    }

    fn progress(&mut self, title: &str, copied: u32) {
        if let Some((job, published, _)) = self.active.as_mut() {
            if job.title == title {
                *published = (*published).max(copied);
            }
        }
    }

    fn removal_progress(&mut self, title: &str, count: u32) {
        if let Some((job, _, removed)) = self.active.as_mut() {
            if job.title == title {
                *removed = (*removed).max(count);
            }
        }
    }

    fn complete(
        &mut self,
        job: &Job,
        mut result: Value,
        now: Instant,
        retry: bool,
    ) {
        let Some((active, copied, removed)) = self.active.take() else {
            return;
        };

        if active.title != job.title {
            self.active = Some((active, copied, removed));
            return;
        }

        self.drain_requested = false;
        result["title_id"] = json!(job.title);
        result["reason"] = json!(job.reason);
        result["copied"] = json!(copied);
        result["removed_blocks"] = json!(removed);
        result["retry_queued"] = json!(retry);

        // An unavailable USB source is not an immediate retry request.
        // Another scan must observe a newly available candidate, or the
        // normal manual/install/close path must request preparation.
        self.deferred_usb.remove(&job.title);
        let arrived_while_active = !self.active_usb_arrivals.is_empty();
        self.active_usb_arrivals.clear();
        if result["state"] == "deferred"
            && result["deferred_reason"] == "usb_unavailable"
            && self.known.contains(&job.title)
        {
            if arrived_while_active && self.enqueue(&job.title, "usb-arrived", now) {
                result["retry_queued"] = json!(true);
            } else {
                self.deferred_usb.insert(job.title.clone());
            }
        }

        self.next_at = Some(now + COOLDOWN);

        if retry {
            let queued = self.enqueue(
                &job.title,
                "resume",
                now,
            );

            result["retry_queued"] = json!(queued);
        }

        self.last = Some(result);
    }

    fn snapshot(&self) -> Value {
        let active = self.active.as_ref().map(|(job, copied, removed)| {
            json!({
                "title_id": job.title,
                "reason": job.reason,
                "copied": copied,
                "removed_blocks": removed,
                "state": if self.drain_requested { "pausing" } else { "preparing" }
            })
        });

        json!({
            "active": active,
            "pending": self.pending.len(),
            "pending_titles": self.pending.iter()
                .map(|job| &job.title)
                .collect::<Vec<_>>(),
            "last": self.last,
            "deferred_count": self.deferred_count,
            "waiting_for_usb": &self.deferred_usb
        })
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());

fn queue() -> std::sync::MutexGuard<'static, Queue> {
    QUEUE.lock().unwrap_or_else(|e| e.into_inner())
}

pub(crate) fn registered(titles: &[String], enabled: bool) {
    queue().registered(titles, enabled, Instant::now());
}

pub(crate) fn usb_sources(sources: BTreeSet<(String, PathBuf)>) {
    queue().usb_sources(sources, Instant::now());
}

pub(crate) fn enqueue(title: &str, reason: &'static str) -> bool {
    queue().enqueue(title, reason, Instant::now())
}

pub(crate) fn closed(title: &str) {
    let mut q = queue();

    if q.known.contains(title) {
        q.enqueue(title, "closed", Instant::now());
    }
}

pub(crate) fn has_ready() -> bool {
    let now = Instant::now();
    let q = queue();
    q.active.is_none()
        && !q.next_at.is_some_and(|at| now < at)
        && q.pending.iter().any(|job| now >= job.ready_at)
}

pub(crate) fn take() -> Option<Job> {
    queue().take(Instant::now())
}

/// These checks are only for Manager cache lifecycle operations. No DATA
/// reader or decoder consults them. The work mutex must be held by callers
/// of request_drain before starting a conflicting mutation.
pub(crate) fn active() -> bool {
    queue().active.is_some()
}

pub(crate) fn request_drain() -> bool {
    queue().request_drain()
}

pub(crate) fn draining() -> bool {
    queue().drain_requested
}

pub(crate) fn progress(title: &str, copied: u32) {
    queue().progress(title, copied);
}

pub(crate) fn removal_progress(title: &str, count: u32) {
    queue().removal_progress(title, count);
}

pub(crate) fn complete(job: &Job, value: Value, retry: bool) {
    queue().complete(job, value, Instant::now(), retry);
}

pub(crate) fn snapshot() -> Value {
    queue().snapshot()
}

/// A productive partial copy can use another slice only when the last
/// verified report still indicated missing rows and room beyond what was
/// copied. The next slice must obtain a fresh server decision and capacity.
/// Preserve the existing retry after a physical removal.
pub(crate) fn retry_after_success(result: &Value, copied: u32, removed: u32) -> bool {
    removed > 0 || (result["state"] == "partial"
        && copied > 0
        && result["remaining_missing"].as_u64().is_some_and(|n| n > 0)
        && result["room_blocks"].as_u64().is_some_and(|n| n > u64::from(copied)))
}

/// A missing or disabled staged SSD configuration authorizes no writes.
/// Both update modes permit outside-game preparation. Mode 1 additionally
/// permits the already implemented game-time builder.
pub(crate) fn staged_bounds(text: &str) -> io::Result<Option<Bounds>> {
    let mut fields = std::collections::BTreeMap::new();

    for line in text.lines() {
        let Some((key, value)) = line.split_once('=') else {
            if line.trim().is_empty() {
                continue;
            }

            return Err(error("Invalid staged reader setting"));
        };

        if !matches!(
            key,
            "ssd" | "ssd_update" | "ssd_mib"
                | "ssd_min_mib" | "ssd_max_mib"
        ) {
            continue;
        }

        let number = value.parse::<u32>()
            .map_err(|_| error("Invalid staged SSD setting"))?;

        if fields.insert(key, number).is_some() {
            return Err(error("Duplicate staged SSD setting"));
        }
    }

    match fields.get("ssd").copied().unwrap_or(0) {
        0 => return Ok(None),
        1 => {}
        _ => return Err(error("Invalid SSD enable state")),
    }

    if fields.get("ssd_update").copied().unwrap_or(0) > 1 {
        return Err(error("Invalid SSD update mode"));
    }

    let target = fields.get("ssd_mib").copied()
        .ok_or_else(|| error("Missing staged SSD capacity"))?;

    let (min, max) = match (
        fields.get("ssd_min_mib"),
        fields.get("ssd_max_mib"),
    ) {
        (None, None) => (target, target),
        (Some(min), Some(max)) => (*min, *max),
        _ => return Err(error("Incomplete staged SSD bounds")),
    };

    if min < 64 || min > target || target > max || max > 40960 {
        return Err(error("Invalid staged SSD capacity bounds"));
    }

    Ok(Some(Bounds {
        min_mib: min,
        target_mib: target,
        max_mib: max,
    }))
}

/// Use the same resolved address already staged for the installed runtime,
/// not a potentially different address obtained from a later DNS lookup.
pub(crate) fn staged_endpoint(
    bytes: &[u8],
    root: &[u8],
) -> io::Result<SocketAddrV4> {
    if bytes.len() < 20
        || &bytes[..8] != b"BNET0001"
        || bytes[17] != 0
    {
        return Err(error("Invalid staged network endpoint"));
    }

    let n = u16::from_be_bytes([bytes[18], bytes[19]]) as usize;

    if n > 4000
        || bytes.len() != 20 + n
        || &bytes[20..] != root
    {
        return Err(error("Staged network root mismatch"));
    }

    let ip = Ipv4Addr::new(
        bytes[8], bytes[9], bytes[10], bytes[11],
    );

    let port = u16::from_be_bytes([bytes[12], bytes[13]]);

    if port == 0
        || !(ip.is_private() || ip.is_link_local())
    {
        return Err(error("Invalid private staged endpoint"));
    }

    Ok(SocketAddrV4::new(ip, port))
}

/// Require an exact current bundled image and its physical lock path.
pub(crate) fn runtime_ready(
    bundled: &[u8],
    installed: &[u8],
) -> bool {
    const MARKER: &[u8] = b"/app0/banana-ssd.lock\0";
    const SHRINK: &[u8] = b"/app0/banana-ssd.shrink\0";

    bundled.len() >= 4096
        && (bundled.starts_with(b"\x7fELF")
            || bundled.starts_with(b"\x4f\x15\x3d\x1d"))
        && installed == bundled
        && bundled.windows(MARKER.len())
            .any(|window| window == MARKER)
        && bundled.windows(SHRINK.len())
            .any(|window| window == SHRINK)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_queue_deduplicates_and_prioritizes_selected_title() {
        let now = Instant::now();
        let mut q = Queue::new();

        q.enqueue("PPSA12345", "startup", now);
        q.enqueue("PPSA12346", "startup", now);
        q.enqueue("PPSA12346", "manual", now);

        assert_eq!(q.pending.len(), 2);

        let job = q.take(now).unwrap();

        assert_eq!(job.title, "PPSA12346");
        assert!(q.take(now).is_none());
    }

    #[test]
    fn drain_preserves_active_ownership_until_physical_worker_completes() {
        let now = Instant::now();
        let mut q = Queue::new();
        assert!(q.request_drain());
        q.enqueue("PPSA12345", "manual", now);
        q.enqueue("PPSA12346", "manual", now);
        let job = q.take(now).unwrap();
        assert!(!q.request_drain());
        assert!(q.drain_requested);
        assert!(q.take(now + COOLDOWN).is_none());
        assert_eq!(q.snapshot()["active"]["state"], "pausing");
        q.progress(&job.title, 1);
        q.complete(&job, json!({"state":"paused"}), now, true);
        assert!(q.request_drain());
        assert!(!q.drain_requested);
        assert_eq!(q.last.as_ref().unwrap()["copied"], 1);
        assert!(q.take(now).is_none());
        assert!(q.take(now + COOLDOWN).is_some());
        assert!(!q.drain_requested);
    }

    #[test]
    fn idle_queue_respects_close_and_control_cooldown() {
        let now = Instant::now();
        let mut q = Queue::new();

        q.enqueue("PPSA12345", "closed", now);

        assert!(q.take(now).is_none());

        let t = now + COOLDOWN;
        let job = q.take(t).unwrap();

        q.progress(&job.title, 2);

        q.complete(&job, json!({"state":"complete"}), t, false);

        q.enqueue("PPSA12346", "manual", t);

        assert!(q.take(t).is_none());

        assert_eq!(
            q.take(t + COOLDOWN).unwrap().title,
            "PPSA12346",
        );

        assert_eq!(q.last.unwrap()["copied"], 2);
    }

    #[test]
    fn idle_queue_reports_removals_separately() {
        let now = Instant::now();
        let mut q = Queue::new();

        q.enqueue("PPSA12345", "manual", now);
        let job = q.take(now).unwrap();

        q.removal_progress(&job.title, 3);
        q.progress(&job.title, 1);

        let active = q.snapshot();

        assert_eq!(active["active"]["copied"], 1);
        assert_eq!(active["active"]["removed_blocks"], 3);

        q.complete(&job, json!({"state":"shrunk"}), now, true);

        let last = q.last.as_ref().unwrap();

        assert_eq!(last["copied"], 1);
        assert_eq!(last["removed_blocks"], 3);
        assert_eq!(last["retry_queued"], true);
    }

    #[test]
    fn idle_queue_preserves_partial_progress_on_retry() {
        let now = Instant::now();
        let mut q = Queue::new();

        q.enqueue("PPSA12345", "manual", now);

        let job = q.take(now).unwrap();

        q.progress(&job.title, 5);
        q.progress(&job.title, 3);

        q.complete(&job, json!({"state":"paused"}), now, true);

        assert_eq!(q.pending.len(), 1);
        assert_eq!(q.last.as_ref().unwrap()["copied"], 5);
        assert_eq!(q.last.as_ref().unwrap()["retry_queued"], true);

        assert!(q.take(now).is_none());

        assert_eq!(
            q.take(now + COOLDOWN).unwrap().title,
            "PPSA12345",
        );
    }

    #[test]
    fn deferred_usb_retries_only_on_new_candidate() {
        let now = Instant::now();
        let title = "PPSA12345".to_owned();
        let mut q = Queue::new();
        q.registered(&[title.clone()], true, now);
        q.usb_sources(BTreeSet::new(), now);
        let job = q.take(now).unwrap();
        q.complete(&job, json!({
            "state":"deferred","deferred_reason":"usb_unavailable"
        }), now, false);
        assert!(q.deferred_usb.contains(&title));
        q.usb_sources(BTreeSet::new(), now + COOLDOWN);
        assert!(q.take(now + COOLDOWN).is_none());
        let present = BTreeSet::from([(title.clone(), PathBuf::from("/mnt/usb0/test"))]);
        q.usb_sources(present.clone(), now + COOLDOWN);
        let job = q.take(now + COOLDOWN).unwrap();
        assert_eq!(job.reason, "usb-arrived");
        q.complete(&job, json!({
            "state":"deferred","deferred_reason":"refresh_runtime"
        }), now + COOLDOWN, false);
        q.usb_sources(present, now + COOLDOWN * 2);
        assert!(q.take(now + COOLDOWN * 2).is_none());
        assert!(!q.deferred_usb.contains(&title));
    }

    #[test]
    fn usb_arrival_during_active_preparation_is_retried_once() {
        let now = Instant::now();
        let title = "PPSA12345".to_owned();
        let mut q = Queue::new();
        q.registered(&[title.clone()], true, now);
        q.usb_sources(BTreeSet::new(), now);
        let job = q.take(now).unwrap();
        let present = BTreeSet::from([(title.clone(), PathBuf::from("/mnt/usb0/test"))]);
        q.usb_sources(present.clone(), now);
        assert!(q.pending.is_empty());
        q.complete(&job, json!({
            "state":"deferred","deferred_reason":"usb_unavailable"
        }), now, false);
        assert_eq!(q.pending.len(), 1);
        assert_eq!(q.last.as_ref().unwrap()["retry_queued"], true);
        let job = q.take(now + COOLDOWN).unwrap();
        assert_eq!(job.reason, "usb-arrived");
        q.usb_sources(present, now + COOLDOWN);
        q.complete(&job, json!({
            "state":"deferred","deferred_reason":"usb_unavailable"
        }), now + COOLDOWN, false);
        assert!(q.take(now + COOLDOWN * 2).is_none());
    }

    #[test]
    fn vanished_usb_arrival_during_preparation_does_not_retry() {
        let now = Instant::now();
        let title = "PPSA12345".to_owned();
        let mut q = Queue::new();
        q.registered(&[title.clone()], true, now);
        let job = q.take(now).unwrap();
        q.usb_sources(BTreeSet::from([(title.clone(), PathBuf::from("/mnt/usb0/test"))]), now);
        q.usb_sources(BTreeSet::new(), now);
        q.complete(&job, json!({
            "state":"deferred","deferred_reason":"usb_unavailable"
        }), now, false);
        assert!(q.take(now + COOLDOWN).is_none());
        assert!(q.deferred_usb.contains(&title));
    }

    #[test]
    fn partial_retry_needs_progress_missing_rows_and_remaining_room() {
        let partial = json!({"state":"partial","remaining_missing":5,"room_blocks":10});
        assert!(retry_after_success(&partial, 4, 0));
        assert!(!retry_after_success(&partial, 0, 0));
        assert!(!retry_after_success(&partial, 10, 0));
        assert!(!retry_after_success(&json!({"state":"partial","remaining_missing":5}),4,0));
        assert!(!retry_after_success(&json!({"state":"partial","remaining_missing":0,"room_blocks":10}),4,0));
        assert!(retry_after_success(&json!({"state":"shrunk"}),0,1));
    }

    #[test]
    fn idle_queue_is_bounded_and_preserves_manual_priority() {
        let now = Instant::now();
        let mut q = Queue::new();

        for i in 0..MAX_PENDING {
            assert!(q.enqueue(
                &format!("PPSA{i:05}"),
                "startup",
                now,
            ));
        }

        assert!(q.enqueue("PPSA99999", "manual", now));
        assert_eq!(q.pending.len(), MAX_PENDING);
        assert_eq!(q.take(now).unwrap().title, "PPSA99999");
    }

    #[test]
    fn idle_preparation_uses_staged_capacity_and_explicit_enable() {
        assert!(staged_bounds("ssd=0\n").unwrap().is_none());

        let fixed = staged_bounds("ssd=1\nssd_mib=512\n")
            .unwrap().unwrap();

        assert_eq!(fixed.min_mib, 512);
        assert_eq!(fixed.target_mib, 512);
        assert_eq!(fixed.max_mib, 512);

        let dynamic = staged_bounds(
            "ssd=1\nssd_update=1\nssd_mib=512\n\
             ssd_min_mib=64\nssd_max_mib=1024\n",
        ).unwrap().unwrap();

        assert_eq!(dynamic.min_mib, 64);
        assert_eq!(dynamic.max_mib, 1024);

        assert!(staged_bounds(
            "ssd=1\nssd_mib=512\nssd_max_mib=1024\n",
        ).is_err());

        assert!(staged_bounds(
            "ssd=1\nssd_mib=512\nssd_mib=1024\n",
        ).is_err());
    }

    #[test]
    fn idle_preparation_uses_runtime_endpoint_identity() {
        let mut bytes = b"BNET0001".to_vec();

        bytes.extend([192, 168, 100, 2]);
        bytes.extend(18773u16.to_be_bytes());
        bytes.extend([2, 0, 4, 0]);
        bytes.extend(7u16.to_be_bytes());
        bytes.extend(b"fixture");

        let endpoint = staged_endpoint(&bytes, b"fixture").unwrap();

        assert_eq!(endpoint.ip().octets(), [192, 168, 100, 2]);
        assert_eq!(endpoint.port(), 18773);

        assert!(staged_endpoint(&bytes, b"foreign").is_err());
    }

    #[test]
    fn idle_preparation_rejects_old_or_foreign_runtime() {
        let mut old = vec![0; 8192];
        old[..4].copy_from_slice(b"\x7fELF");

        assert!(!runtime_ready(&old, &old));

        let mut current = old.clone();
        let marker = b"/app0/banana-ssd.lock\0";

        current[100..100 + marker.len()].copy_from_slice(marker);

        assert!(!runtime_ready(&current, &current));

        let shrink = b"/app0/banana-ssd.shrink\0";
        current[200..200 + shrink.len()].copy_from_slice(shrink);

        assert!(runtime_ready(&current, &current));

        let mut sprx = current.clone();
        sprx[..4].copy_from_slice(b"\x4f\x15\x3d\x1d");
        assert!(runtime_ready(&sprx, &sprx));
        assert!(!runtime_ready(&sprx, &current));
        assert!(!runtime_ready(&current, &old));

        let mut foreign = current.clone();
        foreign[500] = 1;

        assert!(!runtime_ready(&current, &foreign));
    }
}
