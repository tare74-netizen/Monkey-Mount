# Monkey Mount


<!-- MONKEY_DOWNLOADS_BEGIN -->
## Downloads

### Monkey Mount 6.0 FREE (05C13) · Monkey Network Server 6.0 (05C13)

| Platform | Direct download |
| --- | --- |
| **PS5** | [**Monkey Mount 6.0 FREE ELF**](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/Monkey-Mount-6.0-FREE-05C13.elf) |
| **Windows x64 Desktop** | [**Setup.exe**](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/Monkey-Network-Server-6.0-05C13-Windows-x64-Setup.exe) · [Portable ZIP](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/Monkey-Network-Server-6.0-05C13-Windows-x64-Portable.zip) |
| **Linux x64 Desktop** | [Desktop installer (.deb)](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/monkey-network-server-desktop_6.0.0%2B05c13_amd64.deb) |
| **Linux x64 Server** | [Server installer (.deb)](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/monkey-network-server_6.0.0%2B05c13_amd64.deb) |
| **Linux ARM64 Server** | [Server installer (.deb)](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/monkey-network-server_6.0.0%2B05c13_arm64.deb) |

[Release notes and tuning guide](https://github.com/tare74-netizen/Monkey-Mount/releases/tag/v6.0.0-free-05c13) · [Installation and migration](https://github.com/tare74-netizen/Monkey-Mount/blob/v6.0.0-free-05c13/packaging/README.md) · [SHA-256 checksums](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/SHA256SUMS) · [Server source](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v6.0.0-free-05c13/MonkeyNetworkServer-source.tar.gz)

Choose one server edition for network storage. Windows Setup is unsigned. Linux packages target Ubuntu 24.04 or compatible systems with glibc 2.39 or newer. Preserve your settings and learning data before upgrading.

[Previous Mount release](https://github.com/tare74-netizen/Monkey-Mount/releases/tag/v4.4-rc49.1-dual-free-all) · [Previous Network Server 1.3.0-dev](https://github.com/tare74-netizen/Monkey-Mount/releases/tag/network-v1.3.0-dev)

<!-- MONKEY_DOWNLOADS_END -->

**Monkey Incorporate**

## Current release

05C13 adds adjustable shared I/O windows, decoded cache targets and cache hit reporting to FREE network reads. Start with **Auto** for both settings. Refresh the Home mount after saving. Check the actual allocation and cache hits in **I/O Monitor**. Manual targets range from 24 to 44 MiB. Auto can grow beyond 44 MiB when the game index and I/O buffers leave enough memory.

## Project overview

Monkey Mount extends the original Kraken Mount architecture
with network storage integration, BananaDrive management,
BananaPipe networking and combined USB/LAN data delivery.

The project focuses on storage performance, low-latency
data delivery and practical management tools.

## Components

| Component | Purpose |
|---|---|
| BananaDrive | Storage management |
| BananaPipe | Network data transport |
| USB Pipe | Local storage data delivery |
| Dual FREE | Independent USB and LAN readers with shared work reservation |
| Network Server | Host-side library and network services |
| I/O Benchmarks | Physical hardware performance measurements |

## Dual FREE development

- Independent USB and LAN readers share a work queue.
- Configurable LAN reader count and adaptive USB batching.
- Vectored USB reads with fallback support.
- Persistent settings for USB batch sizes, latency thresholds, fill and seek gap.
- Settings take effect after refreshing the Home mount or installing to Home.
- FREE integration across runtime versions 0.5.0–0.5.4.

Physical-console testing of 05C13 remains open. Extended stability and compatibility testing remain open. Historical benchmark results describe their respective tested configurations, not guaranteed performance of this release.

## Performance testing

Real-world PS5 I/O benchmarks using actual compressed game
data, Gigabit Ethernet and a mechanical USB 3.0 hard drive.

Measurements distinguish initial reads, repeated reads,
network throughput, combined throughput and latency.

Cached reads must not be interpreted as physical HDD speed.
Ordered consumption replay is a benchmark analysis method,
not a replacement for actual I/O operations.

## Source comparison

![Reader source comparison](docs/charts/reader-source-comparison.svg)

The Kraken-based management component was compared against
Kraken Mount v0.3.1.

- 8 added files
- 13 modified files
- 35 unchanged files
- 8,701 inserted lines
- 2,593 deleted lines

These figures describe the inspected source files, not
exclusive authorship or total project development effort.

## Credits

Monkey Incorporate is responsible for Monkey Mount project
development, integration, testing and project-specific
extensions.

Original upstream components retain their respective
authors, copyrights and license obligations.

Kraken Mount: Quer3q and contributors.

Original reader development: respective upstream authors
and contributors, including Quer3q and drakmor.


## Repository layout

- `monkey-mount/` — console application source
- `network-server/` — host server source
- `benchmarks/` — benchmark measurements
- `docs/` — technical documentation and comparisons
- `toolchain/` — build environment references

## Release preparation

Release binaries include SHA-256 checksums. Source provenance, distribution licenses and independent build verification remain ongoing responsibilities.


## Measured performance

### BananaPipe network throughput

![Network throughput](docs/charts/bananapipe-throughput.svg)

### BananaPipe request latency

![Network latency](docs/charts/bananapipe-latency.svg)

### Combined USB and LAN throughput

![First-read throughput](docs/charts/dual-first-read-throughput.svg)

### Combined USB and LAN request latency

![First-read latency](docs/charts/dual-first-read-latency.svg)

The measurements were obtained using physical hardware
and actual storage and network read operations.

First-read and repeated-read results are distinguished.
The reported mean P95 is the arithmetic mean of
individual run P95 values, not a pooled percentile.

See [BENCHMARKS.md](BENCHMARKS.md) for methodology.

## Benchmark 0.5 — Latency-first I/O

See the [complete benchmark 0.5 report](docs/BENCHMARK-05.md) for all 120 summary records and performance charts at 80, 100, 120, 150 and 180 MB/s target consumption rates.


## Technical documentation

- [Project modifications](MODIFICATIONS.md)
- [Source provenance](SOURCE-PROVENANCE.md)
- [Benchmark methodology](BENCHMARKS.md)
- [Benchmark source code](benchmarks/source/README.md)
- [Benchmark 0.5 results](docs/BENCHMARK-05.md)


## Project Credits

[Project Credits](CREDITS.md)

## Monkey Network Server – Source code

| Version | Status | Source |
|---|---|---|
| 1.3.0-dev | Development | [Source code and documentation](network-server/1.3.0-dev/) |
| 6.0 (05C13) | Rust | [Source code and documentation](https://github.com/tare74-netizen/Monkey-Mount/tree/v6.0.0-free-05c13/network-server/5.0.0-dev/) |

Both versions include their source code, tests, documentation and license.
The 6.0 source retains the historical directory name for build compatibility.
