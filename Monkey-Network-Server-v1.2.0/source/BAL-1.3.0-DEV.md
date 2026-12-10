# Monkey Network Server 1.3.0-dev — BAL prototype

Development branch only; no release or PS5 changes. AI-assisted implementation.
Build and test from the existing server source directory: `go test ./...` and `go build .`.
The original BNP2 protocol, existing demand reads, sequential prefetch and data cache remain.
Set environment variable MONKEY_LEARNING to off, learn (default), or active before launch.
MONKEY_LEARNING_DIR selects a separate writable profile directory on the host. Default: OS user config directory/MonkeyNetworkServer/learning.
Do not place profiles in a game library. No database service or extra network channel.

Features: bounded asynchronous observation of successful packed-file read requests; source-folder-specific
persistent profiles; file revision validation; conservative cross-session and same-connection transition
prediction; reuse of the current speculative RAM cache/queue; learned jobs yield when demand reads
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
latency using a controlled client; keep cache budget and workload fixed. Do not enable active by default
until repeatable measurements establish a benefit. No physical PS5 test or successful build is claimed here.
