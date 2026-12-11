# Dual Source Reader

Release-oriented, standalone Rust library for ordinary read-only files or
other immutable byte-identical replicas. It is not a complete application
or a benchmark-only implementation.

* Default: two workers per source, 2 MiB maximum chunk, 16 queued tasks.
* Both sources pull real requested ranges concurrently. When both have
  available workers, recent assigned-byte balance targets 50/50. An idle
  source can continue if the other has no idle workers. Balance is bounded
  to avoid compensating for a long imbalance with a large burst.
* Large requests split into disjoint ranges; concurrent requests share the
  same pool. Results are placed at the requested offsets without waiting
  for unrelated requests to finish.
* No predictions, unsolicited reads, disk writes, or disk cache.
* A failed range is retried once on the other source; a failed attempt may
  have transferred partial data. No intentionally duplicated successful
  reads.
* Identity gate: the caller must independently verify each immutable
  source's SHA-256 and length before constructing VerifiedPair. Equal
  names, size, or unauthenticated index metadata are not proof.
* Source adapters must provide concurrent positional reads and finite
  I/O timeouts; the scheduler cannot cancel a blocking device syscall.
  The output buffer may contain partial data on error and must be discarded.
  Stats count successful I/O, not consumption by the application.

## Development checks

    cargo test --manifest-path dual-source-reader/Cargo.toml
    cargo test --release --manifest-path dual-source-reader/Cargo.toml
    cargo clippy --manifest-path dual-source-reader/Cargo.toml --all-targets -- -D warnings

The current change provides the reusable library and unit tests. Source
discovery, trusted digest creation, application integration and UI are
separate work. No existing runtime, release asset, or server is modified.
