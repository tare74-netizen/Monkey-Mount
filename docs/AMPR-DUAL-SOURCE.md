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

## Network-start integration

The development branch now connects the network ZSTD window read to verified
local replicas. During network preparation the manager considers scanned
ZSTD directories with the same title ID, compares the complete index and
validates each 64-byte volume header (archive ID, geometry, size and header
CRC) using the existing Forge format. Remote catalog revisions and local
device/inode/size/mtime/ctime stamps are still checked. Preparation no
longer transfers whole volume contents or uses the old full-byte proof
cache. This is a layout check for trusted immutable copies of one packed
archive, not a proof of complete payload identity. Damaged or changed
payload bytes may pass the metadata check, especially raw chunks without
a content checksum. Do not mix independently created or mutable archives.
The standalone ReplicaSet API above retains its stricter identity contract.

Both network AMPR variants can read an existing compressed window directly
from any admitted accessible local root or from an existing BNP2 connection.
The selection uses observed service time and outstanding reads. There is no
fixed 50/50 split or bandwidth limiter. Local descriptors are read-only,
reused, and checked against the recorded file identity. A failed window is
retried in full where another source is available. The runtime keeps the
original worker pool, destination scratch and decode path; it does not add
a second large cache. Descriptor concurrency remains bounded by the eight
local slots and existing network worker settings. The current plan admits up
to sixteen local roots. Ordinary application file access permissions apply.

The archive must remain immutable. The existing BNP2 read protocol does not
carry a cryptographic digest or remote revision on every read; a fresh
verification is required after changing a source. The local metadata stamps
are change-detection evidence, not cryptographic authentication. A slow or
blocked final read can still delay completion. No attempt is made to obtain
additional filesystem privileges.

Only the network-start path is connected in this revision. Native local
startup, reverse network assistance, and UI controls for source selection
are not implemented. The original local AMPR binaries and stable release
are unchanged. The new runtime and plan encoder still require console-target
compilation and hardware validation. The inherited RC3.1.1 ELF is NOT the
new multi-source binary.
