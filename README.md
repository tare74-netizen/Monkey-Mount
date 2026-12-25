# Monkey Mount


<!-- MONKEY_DOWNLOADS_BEGIN -->
## Downloads

### Monkey Mount v4.4 RC49.1 Dual FREE All — Latest

[Download PS5 ELF](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc49.1-dual-free-all/Monkey-Mount-v4.4-RC49.1-Dual-Free-All.elf) · [SHA-256](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc49.1-dual-free-all/SHA256SUMS) · [Release page](https://github.com/tare74-netizen/Monkey-Mount/releases/latest)

### Monkey Network Server v1.3.0-dev

[Download all platforms](https://github.com/tare74-netizen/Monkey-Mount/releases/download/network-v1.3.0-dev/Monkey-Network-Server-v1.3.0-dev-DESKTOP.zip) · [SHA-256](https://github.com/tare74-netizen/Monkey-Mount/releases/download/network-v1.3.0-dev/Monkey-Network-Server-v1.3.0-dev-DESKTOP.zip.sha256)

| Platform | Edition |
| --- | --- |
| Windows x64 | Native Desktop |
| Linux x64 | GTK Desktop |
| Linux x64 | Headless Server |
| Linux ARM64 | Headless Server |

Extract the ZIP and follow the included English setup instructions for your platform. The package includes source code and checksums. The server is needed for network storage, not USB-only use.

<!-- MONKEY_DOWNLOADS_END -->


**Monkey Incorporate**

## Current release

Monkey Mount v4.4 RC49.1 Dual FREE All — latest development release.

Companion host software: Monkey Network Server v1.3.0-dev.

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

The release build and initial physical-console operation have been verified. Extended stability and compatibility testing remain open. Historical benchmark results describe their respective tested configurations, not guaranteed performance of this release.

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
| 5.0.0-dev | Experimental development | [Source code and documentation](network-server/5.0.0-dev/) |

Both versions include their source code, tests, documentation and license.
Network 5 is an experimental development version.
