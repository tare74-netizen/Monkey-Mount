# Monkey Mount — Project Modifications

Current release: v4.4-rc49.1-dual-ll

Project development: Monkey Incorporate.

## Project-specific development areas

- BananaDrive storage management.
- Banana Network storage integration.
- BananaPipe network transport and BNP2 integration.
- Monkey Network Server.
- USB Pipe development and evaluation.
- Combined USB/LAN data delivery.
- Dual LL scheduling and integration.
- Source management and switching safeguards.
- Archive metadata management.
- Web management interface extensions.
- Physical hardware benchmarking and diagnostics.

These areas describe Monkey Mount project development.
They do not imply exclusive authorship of every underlying
function, dependency or inherited implementation.

## Kraken-based management component

Compared with Kraken Mount v0.3.1:

| Metric | Count |
|---|---:|
| Added files | 8 |
| Modified files | 13 |
| Unchanged files | 35 |
| Removed files | 0 |
| Inserted lines | 8701 |
| Deleted lines | 2593 |

## Reader components

Comparison against the respective upstream release tags:

| Version | Added | Modified | Unchanged | Insertions | Deletions |
|---|---:|---:|---:|---:|---:|
| 0.5.0 | 4 | 8 | 126 | 924 | 6 |
| 0.5.1 | 4 | 8 | 127 | 924 | 6 |
| 0.5.2 | 4 | 8 | 127 | 924 | 6 |
| 0.5.3 | 4 | 7 | 128 | 765 | 5 |
| 0.5.4 | 4 | 8 | 127 | 924 | 6 |

Repeated changes across supported versions must not be
counted as unique newly authored source code.

See the source comparison CSV files in docs/.

## Benchmark development

The benchmark source snapshots document the progression
from basic I/O measurements to latency-oriented combined
storage scheduling.

The benchmark sources, measurement exports and charts
are maintained as separate technical evidence.

AI-assisted software development was used.
