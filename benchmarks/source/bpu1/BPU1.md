# BPU1 experimental host reader

This standalone Rust example reads AMPRZPK1 v1 ZSTD archives. It has no console integration. It uses the existing 0.5.2 Forge parser and requires no new crates.

One read-only session binds an immutable archive, its validated index and its open PAK files. A request is an in-process pair of u32 fields (first global chunk, nonzero count). The caller lends a separate output buffer until the synchronous return. No wire serialization, path strings or socket layer. A successful completion reports chunk count, stored bytes and the number of logical read ranges. Discard the whole output on error. Keep source files unchanged for the session.

The reader returns concatenated stored bytes, including any raw chunks. It does not decompress. Merge combines only physically contiguous chunks in the same volume, up to 2 MiB per request. Never combine requests across different source assignments in a future Split integration.

From rc6/ampr-network-runtime under WSL:

    cargo test --offline --locked -p ampr-format --example bpu1
    cargo run --offline --locked --release -p ampr-format --example bpu1 -- "/path/to/archive"

The directory must contain ampr_zstd.index and its numbered PAK volumes. Tests create temporary fixtures. Benchmark input is only opened for reading. At most the first 16384 chunks are sampled. Two rounds reverse baseline and merged order. Sequential and shuffled windows use up to eight adjacent chunks per request. Timings include OS caching and host filesystem overhead. p95 measures request service time in microseconds. Range counts are not physical USB operations. Compare identical workloads. Neither a WSL mount nor a cache hit measures raw PS5 USB performance.

Limitations: one file descriptor per volume, resident table, no hotplug recovery, no payload verification or decoder, no device firmware changes. The example is not used by the normal build.

## USB library catalog (WSL)

From rc6/bpu1 run:

    cargo test --locked
    cargo run --locked --release -- list "/mnt/e/PS5" 5
    cargo run --locked --release -- bench "/mnt/e/PS5" PPSA12345 5

Replace the directory and example ID. Depth defaults to 5 (1–10). This is a separate host crate to keep JSON dependencies out of the AMPR runtime. The original single-archive command still works.

List recognizes ampr_zstd.index and ampr_assets.index with eboot.bin and sce_sys/param.json, including the root itself. It skips nested symlinks. Packed bytes sum .pak files in the scanned subtree. The title preference is Finnish, default language, then US English and any remaining localized title. Catalog discovery does not open PAK payloads or validate archives. Missing markers exclude a game. Malformed metadata produces a warning and a folder label with an empty ID. Bench accepts exactly one matching ZSTD entry and validates its index and volumes on open. LZ4 is catalog-only. No background scan, game launch, or console UI change.
