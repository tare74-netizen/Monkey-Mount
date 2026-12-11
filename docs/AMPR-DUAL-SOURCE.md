# AMPR multi-replica development

Base: RC3.1.1 clean Media-shortcut build (a7e6461). Stable release remains unchanged.

## Data-plane contract

- Only byte-identical immutable replicas may participate. Independently verify the full length and SHA-256 of each file before constructing a ReplicaIdentity. A matching name, title ID, index header or file size does not establish identity.
- Each available source worker claims a disjoint window of the existing destination. No fixed 50/50 split, rate cap, extra data buffer or disk cache is introduced by this layer.
- WindowCursor transfers an exclusive mutable slice to its owner. The caller protects only the short claim operation, not I/O. A CompletedWindow is returned only after the entire range succeeds.
- ReplicaSet retries a failed complete range on another verified source. Failed sources are excluded for the lifetime of the set. Reopening or re-admitting a source requires a newly verified set.
- Adapters must provide finite I/O timeouts. This layer cannot cancel a blocking device syscall, and does not guarantee a slow last request can never delay completion. Callers must bound the amount of outstanding work and never publish an incomplete window.
- Local disks, removable storage and private-network sources are intended to use the same contract; the source kind does not impose a speed quota.

## Current implementation

Both 0.5.1 and 0.5.2 ampr-format source.rs contain identical implementations of VerifiedReplica, WindowClaims, ReplicaSet and WindowCursor. The original source readers remain unchanged. The earlier standalone RC3.5 reader is not used.

The first three replica unit tests passed on the maintainer's WSL system in both variants. Three additional tests cover failed-source quarantine, complete-range retry, all-sources-failed behavior and concurrent caller-owned windows. These additional tests have not yet been executed.

This change does not wire the new primitives into the platform-specific runtime, source discovery, configuration or existing native AIO/BNP2 paths. It is not a working multi-source console release. Do not describe the inherited ELF in this branch as a multi-source build.

## WSL validation

From the console source directory:

    for runtime in ampr-network-runtime ampr-network-runtime-051; do
        cargo test --manifest-path "$runtime/Cargo.toml" -p ampr-format --lib || exit
    done

Run the full format-crate tests in both variants. No console ELF is required for these checks. Real device throughput, source identity acquisition, integration, cancellation and last-window latency remain unverified.
