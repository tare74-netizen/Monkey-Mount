# Monkey Network Server 1.3.0-dev — BAL prototype

Development branch only; no release or PS5 changes. AI-assisted implementation.
Build and test from the existing server source directory: `go test ./...` and `go build .`.
Existing BNP2 operations, demand reads, sequential prefetch and data cache remain compatible.
Set environment variable MONKEY_LEARNING to off, learn, or active (default; automatic Learn & Use) before launch.
MONKEY_LEARNING_DIR selects a separate writable profile directory on the host. Default: OS user config directory/MonkeyNetworkServer/learning.
Do not place profiles in a game library. No database service or extra network channel.

Features: bounded asynchronous observation of successful packed-file read requests; source-folder-specific
persistent profiles; file revision validation; conservative cross-session and same-connection transition
prediction; reuse of the current speculative RAM cache with a separate one-entry learned-work queue; learned jobs yield when demand reads
are active; fallback cooldown on failures and low prediction match ratio; legacy sequential predictor
remains in all modes. Existing memory guard and 25% speculative cache cap remain.
A profile has at most 8192 records and a 16 MiB serialized limit; two profiles active at once; 60 s save interval.
The .blr format is versioned JSON, not the earlier binary prototype. Temp-file + sync + replace.
No checksum yet; corrupt JSON is rejected. Registry is best-effort, not critical data.
Session detection is approximate (10 min idle); paths/revisions, not authoritative title IDs.
The model sees server requests only, not client-side cache hits. Prediction matches measure requested
candidates after scheduling, not proven prefetch completion. Existing cache counters measure actual hits.
No automatic RAM expansion beyond existing configured guard. Registry size is a hard disk limit,
not a Go heap byte limit. No explicit network rate controller, full request coalescing, or percentile metrics yet.

Test plan: stop production or use independent configuration and port; compare OFF, LEARN repeated
workload, then ACTIVE. Record total bytes/time, cache hits, prefetch hits, disk bytes, failures and tail
latency using a controlled client; keep cache budget and workload fixed. Active is now the requested development default. Use off for baseline and learn for observation only. Do not deploy before build/tests and a repeatable comparison. Physical PS5 verification is pending.

Autonomous update: the original sequential queue retains priority; learned work is skipped during demand reads, pending sequential work, or cooldown. Demand reads lasting at least 25 ms pause learned work for 250 ms; read failures pause it for two seconds. These are conservative unmeasured starting thresholds. Desktop shutdown waits for registry flush. Existing protocol, source validation, cache budget, and original sequential predictor are unchanged. Prediction match counts are not actual completed cache hits. 

Shared-read integration: active mode only, 32 lock shards, no new workers. Same revision and aligned offset share an in-flight read. Speculative callers never wait; demand callers can join or retry a failed speculative read. Late joins have separate statistics and are not counted as ready cache hits. Off and learn modes retain the legacy disk/cache path.  No claim of measured production throughput.

## Server-guided SSD assistance

A client that detects input pressure can request BNP2 operation 5 for a packed
range. The server follows the operation 3 read path. Only a successful, complete
.pak request of 1–262144 bytes can receive a suggestion. Response bit 63 of
the size field carries that suggestion. Mask it before comparing the size.
Operation 3 always reports the unmodified file size. The payload is identical.
A hint never confirms SSD availability. The client controls admission, budgets,
verification, durable publication and the availability bitmap.

| MONKEY_LEARNING | Operation 5 |
| --- | --- |
| off | Read normally. Keep no Learning history and send no hints. |
| learn | Record exact demand ranges without sending hints. |
| active (default) | Suggest a range after repeated operation 5 requests for the same file revision, offset and length. |

Ordinary requests still teach the RAM predictor. They do not increase SSD
request counts. Operation 5 needs no second round trip. The live table holds
8192 slots. Collisions can discard history. The Learning worker saves up to
four exact ranges per aligned window in the existing version 1 .blr records.
Old profiles start with no exact ranges. On loading the folder profile, the
worker restores repeated ranges for matching catalogue revisions only.
Profile loading is asynchronous, so the first request can precede restoration.
A changed revision starts cold. Console RAM hits and USB-only reads remain
invisible to this server.

The dashboard, desktop status and BNP2 operation 4 expose suggestion counts.
mirror_read_v1 signals protocol support, mirror_active indicates active advice,
mirror_requests counts successful operation 5 responses, mirror_hints counts
positive suggestions and mirror_restored counts restored slots. None measures
actual SSD writes.

Run go test -race ./... and go test -race -tags desktop ./... on Linux with
the desktop libraries. For the TCP compatibility suite, build the CLI with
go build -o /tmp/monkey-native . and run python3 -m unittest -v test_compat.
