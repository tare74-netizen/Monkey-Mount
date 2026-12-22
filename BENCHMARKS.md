# Monkey Mount I/O Benchmarks

## Hardware

- Physical PS5 console
- Gigabit Ethernet
- Mechanical USB 3.0 hard drive
- Actual compressed game data

## Methodology

The benchmarks execute real storage and network reads.
Repeated reads may benefit from system caching.

Ordered consumption replay evaluates the availability of
previously measured read completions at different
consumption rates.

Replay stalls and physical storage latency are distinct
metrics.

## Results

Measurement exports are stored in `benchmarks/results/`.

Original measurement files are preserved separately with
their original SHA-256 checksums.

Public exports retain selected measurement columns and
exclude unrelated identifying information.

## Interpretation

Throughput, request latency, ordered stalls and caching
effects must be reported separately.

Calculated decompressed throughput is an estimate based
on the applicable compression ratio, not a directly
measured decompressor benchmark.

## Benchmark 0.5 — Latency-first I/O

See the [complete benchmark 0.5 report](docs/BENCHMARK-05.md) for all 120 summary records and performance charts at 80, 100, 120, 150 and 180 MB/s target consumption rates.
