# Monkey Mount


<!-- MONKEY_DOWNLOADS_BEGIN -->
## Downloads

### Monkey Mount v4.4 RC49.1 Dual LL

PlayStation 5 — original tested ELF.

Release asset pending publication.

### Monkey Network Server 1.3.0-dev

**[Download Network Server — all platforms](https://github.com/tare74-netizen/Monkey-Mount/releases/download/network-v1.3.0-dev/Monkey-Network-Server-v1.3.0-dev-DESKTOP.zip)**

[SHA-256 checksum](https://github.com/tare74-netizen/Monkey-Mount/releases/download/network-v1.3.0-dev/Monkey-Network-Server-v1.3.0-dev-DESKTOP.zip.sha256)

| Platform | Edition |
| --- | --- |
| Windows x64 | Native Desktop |
| Linux x64 | GTK Desktop |
| Linux x64 | Headless Server |
| Linux ARM64 | Headless Server |

The ZIP includes all four builds, source code,
English setup instructions and checksums.

<!-- MONKEY_DOWNLOADS_END -->


**Monkey Incorporate**

## Current release

Monkey Mount v4.4-rc49.1-dual-ll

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
| Dual LL | Combined USB and LAN data delivery |
| Network Server | Host-side library and network services |
| I/O Benchmarks | Physical hardware performance measurements |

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

AI-assisted software development was used.

## Repository layout

- `monkey-mount/` — console application source
- `network-server/` — host server source
- `benchmarks/` — benchmark measurements
- `docs/` — technical documentation and comparisons
- `toolchain/` — build environment references

## Release preparation

Source provenance, dependency completeness, distribution
licenses and independent build verification must be
completed before publishing release binaries.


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
