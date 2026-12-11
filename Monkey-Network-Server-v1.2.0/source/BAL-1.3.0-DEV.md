# Monkey Network Server 1.3.0-dev — BAL prototype

Development branch only; no release or PS5 changes. AI-assisted implementation.
Build and test from the existing server source directory: `go test ./...` and `go build .`.
The original BNP2 protocol, existing demand reads, sequential prefetch and data cache remain.
Set environment variable MONKEY_LEARNING to off, learn, or active (default; automatic Learn & Use) before launch.
MONKEY_LEARNING_DIR selects a separate writable profile directory on the host. Default: OS user config directory/MonkeyNetworkServer/learning.
Do not place profiles in a game library. No database service or extra network channel.

Features: bounded asynchronous observation of successful packed-file read requests; source-folder-specific
persistent profiles; file revision validation; conservative cross-session and same-connection transition
prediction; reuse of the current speculative RAM cache with a separate one-entry learned-work queue; learned jobs yield when demand reads
are active; fallback cooldown on failures and low prediction match ratio; legacy sequential predictor
remains in all modes. Existing memory guard and 25% speculative cache cap remain.
A profile has at most 65536 records and a 64 MiB serialized limit; up to 32 profiles active at once; 60 s save interval. Idle profiles are unloaded after 10 minutes. Existing version-1 JSON profiles remain compatible. These are fixed registry limits, not a global memory budget: 32 full-sized serialized profiles could represent up to 2 GiB on disk, while Go heap use and temporary serialization allocations may differ. The existing game-data RAM cache budget is unchanged.
The .blr format is versioned JSON, not the earlier binary prototype. Temp-file + sync + replace.
No checksum yet; corrupt JSON is rejected. Registry is best-effort, not critical data.
Session detection is approximate (10 min idle); paths/revisions, not authoritative title IDs.
The model sees server requests only, not client-side cache hits. Prediction matches measure requested
candidates after scheduling, not proven prefetch completion. Existing cache counters measure actual hits.
No automatic RAM expansion beyond existing configured guard. Registry size is a hard disk limit,
not a Go heap byte limit. No explicit network rate controller, full request coalescing, or percentile metrics yet.

Test plan: stop production or use independent configuration and port; compare OFF, LEARN repeated
workload, then ACTIVE. Record total bytes/time, cache hits, prefetch hits, disk bytes, failures and tail
latency using a controlled client; keep cache budget and workload fixed. Active is now the requested development default. Use off for baseline and learn for observation only. Do not deploy before build/tests and a repeatable comparison. No physical PS5 test or successful build is claimed here.

Autonomous update: the original sequential queue retains priority; learned work is skipped during demand reads, pending sequential work, or cooldown. Demand reads lasting at least 25 ms pause learned work for 250 ms; read failures pause it for two seconds. These are conservative unmeasured starting thresholds. Desktop shutdown waits for registry flush. Existing protocol, source validation, cache budget, and original sequential predictor are unchanged. Prediction match counts are not actual completed cache hits. No new UI or remote settings API.

Shared-read integration: active mode only, 32 lock shards, no new workers. Same revision and aligned offset share an in-flight read. Speculative callers never wait; demand callers can join or retry a failed speculative read. Late joins have separate statistics and are not counted as ready cache hits. Off and learn modes retain the legacy disk/cache path. Isolated coordinator tested with Go race detector; full server build and integration testing still required. No claim of measured production throughput.
