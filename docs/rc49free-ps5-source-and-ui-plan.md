# RC49FREE - PS5 source architecture and UI completion

Baseline: 7e7012be4c827332401978264b9d7efabafe9f88

## 1. Architecture

- Only Rust Network Server makes adaptive optimization decisions.
- DATA remains on 18773, Management on 18774 and CONTROL on 18775.
- PS5 measures, executes and acknowledges.
- Local source availability and integrity checks are deterministic
  safety mechanisms, not an independent optimization engine.
- Original DATA protocol and working read/decompression paths
  must not be changed unnecessarily.
- No Go server.

## 2. Source behavior

| Available source | Reader assignment |
| --- | --- |
| Internal SSD | Existing native/local reader |
| Internal M.2 SSD | Existing native/local reader |
| USB only | Single USB |
| LAN only | Single LAN |
| Verified matching LAN and USB | Dual FREE |

The original launch source does not determine the final assignment.

USB-first and network-first launches must use equivalent verified
source capabilities when a matching pair exists.

A missing second source must not prevent the first source from
starting or operating. Discovery and verification of a new source
must be bounded and must not block the active read chain.

A second source may participate only after title, revision, archive
identity, index geometry, volume identity and source availability
have been verified.

Title ID alone does not establish equivalence.

Never return fabricated data or successful zero-filled reads.

## 3. Current source audit

### Verified implementations

- network_launch.rs selects Single LAN or Dual during network
  preparation.
- network.rs split_plan compares ZSTD indexes, archive identifiers,
  volume headers, sizes and file identity stamps.
- Existing verification currently accepts USB replicas from
  /mnt/usb0 through /mnt/usb7.
- 10H4G1 implements runtime parking and restoration of the FREE
  USB reader, while LAN readers continue in the same shared queue.
- 10H4G2 implements server-controlled Single trials, measured
  starvation monitoring and anti-oscillation cooldown.
- Server-side persistent title learning, desired block maps,
  published inventory, renewable copy reservations and guarded
  outside-game shrink reservations are implemented.
- Existing capacity bounds are 64 to 16384 MiB.
- SSD runtime cache reads do not need a new server plan.
- Actual PS5 console behavior remains to be verified.

### Remaining gaps

1. Local USB startup currently follows the local launch path.
   It does not yet establish equivalent USB-first network
   capabilities for automatic Dual operation.

2. Network preparation chooses the split capability at mount.
   A missing USB replica currently results in native Single LAN.
   The 10H4G1 mode change only applies to an existing Dual-capable
   FREE reader session.

3. Current runtime Single switching parks USB, not LAN.
   A dedicated Single USB safety state and safe LAN reattachment
   are not yet demonstrated.

4. FREE LAN read failure is not equivalent to verified USB-only
   continuation. Preserve request identity and ownership when
   adding bidirectional source failure handling.

5. Current CONTROL_SYNC reports capacity limits, learning mode,
   reader state, physical map inventory and progress. Explicit
   effective user policy and source capabilities require completion.
   In particular the SSD update schedule is not reported as a
   separate explicit policy field.

6. Current ssd::init may create map/data files, initialize a new
   archive header and truncate invalid tails before CONTROL is
   established. Separate read-only use of committed records from
   authorized physical cache mutations.

7. PS5 UI still contains obsolete statements:
   - Runtime resizing is not enabled yet.
   - Reader assignment is chosen only at Mount.
   - Static initial reader counts are presented as running state.
   - DEEP LEARN may enable meter counters even if the user's
     separate meter checkbox is off.
   - I/O status contains assumptions about AMPR 0.5.2.
   - Separate SSD throughput is not currently exposed locally.

8. Current server Intelligence JSON contains runtime_mode and
   SSD planner decisions. UI coverage is incomplete and the
   old read-only planning label is misleading.

## 4. CONTROL policy and offline operation

User settings are constraints and permissions, not commands issued
by an independent PS5 planner.

Report effective:
- SSD Assist enabled/disabled.
- SSD update policy: outside game or during and outside game.
- Minimum, initial and maximum capacity.
- Learning mode.
- Automatic reader mode permission.
- Verified available source capabilities.
- Relevant effective reader settings.

Distinguish:
- Saved user preference.
- Applied runtime configuration.
- Server-observed preference.
- Command issued by Rust.
- Command acknowledged by PS5.
- Actual reader assignment and physical cache state.

Unknown, unavailable and stale values must remain explicit.

Use a compatible CONTROL extension or a separately versioned
message. Do not silently reinterpret existing wire fields.

Without CONTROL:
- No new SSD block copy authorization.
- No new independent SSD planner or adaptive cache builder.
- No capacity change or policy-driven eviction.
- Continue using valid published SSD blocks.
- Do not expose records belonging to another archive.
- Do not overwrite or truncate existing cache data merely
  because the server is absent.
- Safely stop outstanding copy work on lost authorization.
- Retain the persistent server profile independently of the PS5
  physical cache.
- Continue reading from the remaining verified data source.

A local safety response to an actual source failure is permitted.
It is not a cache optimization decision.

## 5. Development batches

### 10H6A - Policy and capability synchronization

Inspect and extend the shared CONTROL contract between the Rust
server, Manager and all five network runtimes.

The server must respect enabled state, update schedule, capacity
bounds, user permissions, verified source availability and
physical reservation ownership.

Unknown or stale policy cannot authorize a new physical mutation.

Keep existing DATA operations unchanged.

### 10H6B - USB-first and LAN-first source preparation

Introduce a common verified source descriptor for supported
network/USB ZSTD titles.

Preserve conventional internal SSD and M.2 startup paths.

USB-first startup must work without a reachable server.
LAN-first startup must work without USB.

Allow later verification of an additional source without mounting
the running title again. Do not assume compatibility by title ID.

Reuse existing archive and replica validation where possible.

### 10H6C - Bidirectional source safety

Support:
- Single LAN to Dual.
- Single USB to Dual.
- Dual to Single LAN when USB becomes unavailable.
- Dual to Single USB when LAN DATA becomes unavailable.

Use bounded source probes outside the hot read path.

Never abandon claimed windows or complete the same request twice.
A partial failed read must not be published as successful data.

Only reintroduce a recovered source after verified availability.
Use cooldown and hysteresis to avoid repeated transitions.

No independent optimal-mode decision by PS5.

### 10H6D - Strict offline SSD cache behavior

Separate committed read-only map recovery from authorized
creation, copying, growth, shrink and eviction.

Existing verified cache data remains usable without CONTROL.

Absent or mismatched cache data is not invented, rebuilt or
overwritten independently.

Preserve the shared physical ownership lock and transaction
safety. Do not interrupt an active reserved copy or relocation.

Persist title-specific learning and desired maps on the server.
Synchronize published physical inventory separately.

Keep the current 16 GiB maximum until console evidence supports
a change.

### 10H6E - PS5 ELF UI

Organize Network/Storage settings into:
1. Learning.
2. SSD Assist.
3. I/O Control and Monitor.

Provide clear actual state:
- Local SSD / M.2.
- Single USB.
- Single LAN.
- Dual FREE.
- USB/LAN temporarily unavailable.
- Source verification pending.
- CONTROL disconnected.
- SSD preparation, actual copied blocks and published usage.

Distinguish stored settings from effective settings.
Explain which changes require mount refresh and which are runtime
commands.

Do not infer runtime mode from an initial reader count.
Do not display unavailable measurements as zero.
Do not confuse shared-queue starvation with summed Single
worker read times.

Update both Manager ui.html and its rendered preview.
Keep the existing project identity and navigation.

### 10H6F - Hardware acceptance

Verify on PS5:
1. Normal internal SSD and M.2 paths unchanged.
2. USB-only startup without network.
3. LAN-only startup without USB.
4. USB-first verified pair entering Dual.
5. LAN-first verified pair entering Dual.
6. Loss and return of LAN DATA.
7. Loss and return of USB.
8. Loss of CONTROL during ordinary reading and SSD copying.
9. Existing SSD map remains readable offline.
10. No unauthorized SSD copy, shrink or eviction.
11. Outside-game versus in-game update permission.
12. Persistent title history and verified inventory reconciliation.
13. Actual mode acknowledgement and consistent UI.
14. No repeated source or capacity oscillation.
15. Real starvation and cache benefit, including learning overhead.

Compare LEARN, DEEP LEARN and disabled instrumentation where
appropriate. Use observed performance, not estimated benefit.

## 6. Verification discipline

Before each source-code commit:
- Verify baseline and original source hashes.
- Create backup and isolated patch.
- Verify exact changed file set.
- Rust regression tests, Linux release and Windows target check.
- All five runtime host tests and real PS5 target checks.
- Manager typecheck when affected.
- check_rc491.py and rendered UI checks where relevant.
- Verify source integrity, commit, push and remote revision.

Do not build unnecessary intermediate ELFs.
Do not report console PASS based only on host/type/link checks.

Preserve the original read chain whenever no change is required.


## 7. Consolidated measurement and settings completion

The same PS5 measurement feeds its local I/O display and server I/O
Monitor/Storage Sources. Server monitor remains host-specific. A
display ON/OFF switch affects presentation only. Base measurements
continue independently of OFF/LEARN/DEEP LEARN. The MIO2 interval,
source identity, counts and age are authoritative; unmeasured decoder
throughput is not inferred. Retire D1/MTL2 meter compatibility output
only after the replacement is verified on all five runtimes.

Rust owns the authoritative settings and their revision. The PS5
settings panel remains an equivalent remote interface to web and native
desktop: fetch the server's effective configuration, submit requested
changes on CONTROL, and show only server-confirmed values as applied.
Competing changes must be revision-checked; reject stale requests and
refresh the panel. Separate user requests, accepted configuration,
runtime application acknowledgement and actual source state. Offline
shared controls are read-only/unavailable, while the last confirmed
safe configuration and existing verified cache can be used without
authorizing new optimisation or cache mutations.

Windows requires an actual desktop window with the existing UI,
integrated tray, safe start/stop/restart and autostart. Browser access
remains available; a browser shortcut alone is not the desktop app.
Only the Rust server decides. Local source safety is deterministic,
not a separate planner.

These requirements do not imply completed hardware acceptance. Validate
each coordinated batch with full Rust/SDK checks and real PS5 testing.

### SSD execution visibility and incomplete evidence

MIO2 adds a versioned local SSD prerequisite byte. MIO1 is accepted
with that prerequisite unknown. The same fresh, session-scoped sample
is shown on PS5 and server; it does not authorize operations. The
server distinguishes current reservation, reported progress and
published inventory from plan previews. Learning OFF does not hide
execution of an already authorized prepared plan. Record received
BEGIN attempts and refusal reasons; missing reports are unknown.

A discontinuous PS5 dropped-event counter invalidates current SSD
ranking and starvation/quiet intervals. Keep persistent title history,
published maps and frozen reservations intact; resume fresh live
evidence on subsequent clean intervals. Actual disk-space safety
remains independent. No destructive changes to the DATA chain.

### Measurement provenance and acceptance matrix (work branch)

Scope: current shared I/O and SSD execution displays. "Fixture" means
the production JavaScript functions were exercised with supplied
synthetic snapshots, not a Rust or console PASS. All console entries
remain unverified. Host-only Rust metrics must never substitute for
missing PS5 measurements.

| Displayed value | Origin and transport | UI calculation | Code | Tested here | Console |
| --- | --- | --- | --- | --- | --- |
| LAN, USB, SSD bytes/s | completion hooks -> IoAccumulator -> MIO2 interval_bytes and span_us -> client_io; same local banana-io.stats | bytes / measured seconds | yes | shared I/O fixture | not verified |
| Total bytes/s | same three rows, same window | sum only when every required row is measured | yes | fixture, missing row | not verified |
| LAN, USB, SSD interval latency | completion monotonic timestamps -> interval_latency_us and interval_reads | elapsed us / completed logical windows | yes | fixture, missing and zero reads | not verified |
| Cumulative bytes, successful windows, errors | source-specific IoAccumulator -> MIO2 totals | direct; stale/unknown is missing | yes | fixture | not verified |
| Average and peak source latency | MIO2 total latency/read count, measured maximum | no manufactured interval peak | yes | fixture for stale, Rust tests pending | not verified |
| Sample age and interval | console monotonic interval; server receive age or local console clock | freshness gate; distinct clock domains | yes | stale fixture | not verified |
| Actual Single/Dual and USB gate | active reader status at MIO2 sample; OP11 heartbeat | explicit mapping, unknown stays unknown | yes | partial fixture | not verified |
| Local SSD prerequisite | config, cache availability, copy worker state, mode/USB/inventory/socket -> MIO2 ssd_gate | fresh session-scoped label | yes | SSD execution fixture | not verified |
| Build attempts and authorization | validated BUILD_BEGIN reaching reservation service -> build_execution | count, last result; not inferred from hits | yes | SSD fixture; Rust tests pending | not verified |
| Published blocks and progress | OP11 actual used_blocks, build_done, build_total -> build_execution | current physical map report | yes | SSD fixture | not verified |
| Last completed or cancelled reservation | server-validated BUILD_FINISH/CANCEL -> build_execution | terminal result, not a throughput estimate | yes | SSD fixture | not verified |
| Missing/copyable blocks | verified server desired map reconciled with console inventory | fresh matching session only | yes | SSD fixture | not verified |
| Actual SSD reads | MIO2 SSD interval_reads | never equated with build success | yes | SSD fixture | not verified |
| Decoder throughput | no verified measurement point yet | unavailable | no | no | not verified |
| Data starvation | MTL3 wait snapshot -> checked counter delta, distinct shared-queue vs summed Single worker time | separate metrics | yes | earlier tests reported, rerun pending | not verified |
| Queue/overlap/parallel depth | MTL3 per-event timestamps, request IDs, queue fields -> timing engine -> timing JSON | real observations, separate from base I/O | yes | audit and full regressions pending | not verified |
| Learning counts and persistent hot blocks | OP9 successful events -> learning and verified title store | read-event evidence, not MIO totals | yes | full regressions pending | not verified |
| Server network, disk, prefetch rates | Rust host stats counters -> management state | host counter delta / poll interval; not PS5 throughput | yes | host provenance/timing audit pending | not verified |
| Server read latency, connections, active reads, cache, RAM, errors, byte totals | Rust host stats -> management state | host-only deltas/ratios or direct values | yes | host audit pending | not verified |

Order: finish telemetry provenance and tests first, then authoritative
settings over CONTROL. Add verified LAN-to-USB failure fallback as
a separate audited step. USB-first startup is deferred to a separate
update; no USB-first changes in this measurement batch.
