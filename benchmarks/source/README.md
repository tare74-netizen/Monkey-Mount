# Monkey Incorporate — I/O Benchmark Sources

These source snapshots document the development of the
Monkey Mount storage and network benchmarking tools.

| Version | Development focus |
|---|---|
| BPU1 | Packed USB library discovery and benchmark selection |
| 0.1 | Standalone USB, BNP2 and combined I/O |
| 0.2 | Initial and repeated reads, plain and merged USB |
| 0.3 | Worker counts and bounded USB reservations |
| 0.4 | Ordered stalls, USB gaps and adaptive reservations |
| 0.5 | Latency-first scheduling and ordered consumption replay |

All source revisions are recorded in SOURCE-REVISIONS.tsv.

The source snapshots preserve their original implementation.
They are historical development references, not separate
current Monkey Mount releases.

BPU1 and historical build scripts may require their original
workspace layout and dependencies. Standalone build
compatibility has not yet been verified.

The measurements were obtained using real I/O operations
on physical hardware and actual compressed game data.

Project development and testing: Monkey Incorporate.

Existing upstream copyrights and license obligations
remain applicable.
