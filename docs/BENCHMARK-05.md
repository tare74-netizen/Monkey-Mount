# Monkey Mount — I/O Benchmark 0.5

Real storage and network reads on physical PS5 hardware.

Hardware: Gigabit Ethernet and mechanical USB 3.0 HDD.

Ordered consumption replay evaluates measured read completions at five target consumption rates.

Replay stall metrics are distinct from physical device service latency.

All 120 summary records are retained.

## Sequential — 80 MB/s

![Throughput](charts/io05-seq-80-throughput.svg)

![Stalls](charts/io05-seq-80-stall.svg)

![Worst stalls](charts/io05-seq-80-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 131.51 | 1.906 | 7.147 | 0 | 5.941 |
| LAN only (4 lanes) | 115.38 | 0.158 | 0.634 | 0 | 23.323 |
| Reserve 4 MiB | 217.26 | 11.135 | 28.205 | 1 | 49.732 |
| Reserve 8 MiB | 231.19 | 0.000 | 0.000 | 0 | 82.015 |
| Urgent 04 | 229.41 | 11.310 | 25.479 | 1 | 81.953 |
| Urgent 1 MiB | 176.08 | 1.384 | 3.656 | 0 | 22.992 |
| Urgent 2 MiB | 198.31 | 6.171 | 8.765 | 0 | 27.131 |
| Urgent 4 MiB | 222.05 | 8.555 | 17.173 | 0 | 41.177 |
| Urgent 8 MiB | 237.16 | 34.627 | 57.391 | 3 | 72.205 |
| Adaptive low 0 | 208.06 | 4.981 | 19.926 | 0 | 37.514 |
| Adaptive low 2 | 189.14 | 2.140 | 8.562 | 0 | 34.593 |
| Adaptive low 4 | 206.53 | 3.605 | 14.422 | 0 | 36.983 |

## Shuffled — 80 MB/s

![Throughput](charts/io05-shuffle-80-throughput.svg)

![Stalls](charts/io05-shuffle-80-stall.svg)

![Worst stalls](charts/io05-shuffle-80-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 49.45 | 2388.519 | 38.897 | 52 | 23.495 |
| LAN only (4 lanes) | 113.97 | 11.666 | 31.178 | 1 | 29.516 |
| Reserve 4 MiB | 182.61 | 9.619 | 22.012 | 1 | 40.781 |
| Reserve 8 MiB | 200.18 | 13.207 | 52.830 | 1 | 72.246 |
| Urgent 04 | 187.53 | 25.223 | 36.507 | 3 | 56.633 |
| Urgent 1 MiB | 159.18 | 0.000 | 0.000 | 0 | 30.039 |
| Urgent 2 MiB | 174.93 | 5.092 | 11.740 | 0 | 32.168 |
| Urgent 4 MiB | 178.73 | 1.568 | 2.664 | 0 | 40.913 |
| Urgent 8 MiB | 177.29 | 23.632 | 37.999 | 2 | 63.506 |
| Adaptive low 0 | 157.74 | 2.284 | 9.136 | 0 | 27.777 |
| Adaptive low 2 | 147.05 | 2.977 | 10.280 | 0 | 21.810 |
| Adaptive low 4 | 163.83 | 0.000 | 0.000 | 0 | 31.761 |

## Sequential — 100 MB/s

![Throughput](charts/io05-seq-100-throughput.svg)

![Stalls](charts/io05-seq-100-stall.svg)

![Worst stalls](charts/io05-seq-100-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 131.51 | 6.756 | 18.424 | 0 | 5.941 |
| LAN only (4 lanes) | 115.38 | 1.681 | 3.670 | 0 | 23.323 |
| Reserve 4 MiB | 217.26 | 13.626 | 29.215 | 1 | 49.732 |
| Reserve 8 MiB | 231.19 | 0.000 | 0.000 | 0 | 82.015 |
| Urgent 04 | 229.41 | 13.930 | 26.933 | 2 | 81.953 |
| Urgent 1 MiB | 176.08 | 2.099 | 4.603 | 0 | 22.992 |
| Urgent 2 MiB | 198.31 | 7.393 | 9.576 | 0 | 27.131 |
| Urgent 4 MiB | 222.05 | 10.331 | 19.295 | 0 | 41.177 |
| Urgent 8 MiB | 237.16 | 38.240 | 59.291 | 3 | 72.205 |
| Adaptive low 0 | 208.06 | 5.494 | 21.974 | 1 | 37.514 |
| Adaptive low 2 | 189.14 | 2.594 | 9.606 | 0 | 34.593 |
| Adaptive low 4 | 206.53 | 3.941 | 15.763 | 0 | 36.983 |

## Shuffled — 100 MB/s

![Throughput](charts/io05-shuffle-100-throughput.svg)

![Stalls](charts/io05-shuffle-100-stall.svg)

![Worst stalls](charts/io05-shuffle-100-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 49.45 | 2975.184 | 39.610 | 69 | 23.495 |
| LAN only (4 lanes) | 113.97 | 13.497 | 31.572 | 1 | 29.516 |
| Reserve 4 MiB | 182.61 | 10.479 | 24.582 | 1 | 40.781 |
| Reserve 8 MiB | 200.18 | 13.318 | 53.274 | 1 | 72.246 |
| Urgent 04 | 187.53 | 29.835 | 39.843 | 3 | 56.633 |
| Urgent 1 MiB | 159.18 | 0.081 | 0.326 | 0 | 30.039 |
| Urgent 2 MiB | 174.93 | 6.112 | 12.721 | 0 | 32.168 |
| Urgent 4 MiB | 178.73 | 5.428 | 6.967 | 0 | 40.913 |
| Urgent 8 MiB | 177.29 | 27.349 | 40.164 | 2 | 63.506 |
| Adaptive low 0 | 157.74 | 4.194 | 12.536 | 0 | 27.777 |
| Adaptive low 2 | 147.05 | 6.120 | 11.522 | 0 | 21.810 |
| Adaptive low 4 | 163.83 | 0.000 | 0.000 | 0 | 31.761 |

## Sequential — 120 MB/s

![Throughput](charts/io05-seq-120-throughput.svg)

![Stalls](charts/io05-seq-120-stall.svg)

![Worst stalls](charts/io05-seq-120-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 131.51 | 34.925 | 38.190 | 4 | 5.941 |
| LAN only (4 lanes) | 115.38 | 84.627 | 11.656 | 0 | 23.323 |
| Reserve 4 MiB | 217.26 | 15.287 | 29.889 | 1 | 49.732 |
| Reserve 8 MiB | 231.19 | 0.036 | 0.146 | 0 | 82.015 |
| Urgent 04 | 229.41 | 17.905 | 27.835 | 2 | 81.953 |
| Urgent 1 MiB | 176.08 | 2.634 | 5.234 | 0 | 22.992 |
| Urgent 2 MiB | 198.31 | 8.208 | 10.117 | 0 | 27.131 |
| Urgent 4 MiB | 222.05 | 11.515 | 20.709 | 1 | 41.177 |
| Urgent 8 MiB | 237.16 | 40.648 | 60.557 | 3 | 72.205 |
| Adaptive low 0 | 208.06 | 6.057 | 23.340 | 1 | 37.514 |
| Adaptive low 2 | 189.14 | 3.981 | 10.302 | 0 | 34.593 |
| Adaptive low 4 | 206.53 | 4.164 | 16.657 | 0 | 36.983 |

## Shuffled — 120 MB/s

![Throughput](charts/io05-shuffle-120-throughput.svg)

![Stalls](charts/io05-shuffle-120-stall.svg)

![Worst stalls](charts/io05-shuffle-120-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 49.45 | 3380.864 | 40.085 | 84 | 23.495 |
| LAN only (4 lanes) | 113.97 | 117.803 | 31.834 | 2 | 29.516 |
| Reserve 4 MiB | 182.61 | 14.927 | 26.294 | 1 | 40.781 |
| Reserve 8 MiB | 200.18 | 13.392 | 53.570 | 1 | 72.246 |
| Urgent 04 | 187.53 | 33.347 | 43.741 | 3 | 56.633 |
| Urgent 1 MiB | 159.18 | 2.389 | 4.649 | 0 | 30.039 |
| Urgent 2 MiB | 174.93 | 8.367 | 13.374 | 0 | 32.168 |
| Urgent 4 MiB | 178.73 | 13.247 | 11.596 | 0 | 40.913 |
| Urgent 8 MiB | 177.29 | 31.967 | 41.465 | 2 | 63.506 |
| Adaptive low 0 | 157.74 | 6.180 | 14.802 | 0 | 27.777 |
| Adaptive low 2 | 147.05 | 19.854 | 16.762 | 0 | 21.810 |
| Adaptive low 4 | 163.83 | 0.321 | 1.284 | 0 | 31.761 |

## Sequential — 150 MB/s

![Throughput](charts/io05-seq-150-throughput.svg)

![Stalls](charts/io05-seq-150-stall.svg)

![Worst stalls](charts/io05-seq-150-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 131.51 | 226.941 | 47.980 | 8 | 5.941 |
| LAN only (4 lanes) | 115.38 | 525.796 | 16.610 | 0 | 23.323 |
| Reserve 4 MiB | 217.26 | 17.374 | 30.563 | 1 | 49.732 |
| Reserve 8 MiB | 231.19 | 1.356 | 5.425 | 0 | 82.015 |
| Urgent 04 | 229.41 | 21.962 | 28.738 | 2 | 81.953 |
| Urgent 1 MiB | 176.08 | 3.321 | 5.865 | 0 | 22.992 |
| Urgent 2 MiB | 198.31 | 9.184 | 10.854 | 0 | 27.131 |
| Urgent 4 MiB | 222.05 | 12.698 | 22.123 | 1 | 41.177 |
| Urgent 8 MiB | 237.16 | 43.057 | 61.823 | 4 | 72.205 |
| Adaptive low 0 | 208.06 | 7.186 | 24.706 | 1 | 37.514 |
| Adaptive low 2 | 189.14 | 6.403 | 10.997 | 0 | 34.593 |
| Adaptive low 4 | 206.53 | 4.416 | 17.551 | 0 | 36.983 |

## Shuffled — 150 MB/s

![Throughput](charts/io05-shuffle-150-throughput.svg)

![Stalls](charts/io05-shuffle-150-stall.svg)

![Worst stalls](charts/io05-shuffle-150-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 49.45 | 3789.500 | 40.560 | 111 | 23.495 |
| LAN only (4 lanes) | 113.97 | 557.846 | 32.097 | 4 | 29.516 |
| Reserve 4 MiB | 182.61 | 46.885 | 28.007 | 1 | 40.781 |
| Reserve 8 MiB | 200.18 | 26.967 | 53.866 | 1 | 72.246 |
| Urgent 04 | 187.53 | 41.059 | 47.639 | 4 | 56.633 |
| Urgent 1 MiB | 159.18 | 42.354 | 10.750 | 0 | 30.039 |
| Urgent 2 MiB | 174.93 | 29.261 | 14.027 | 0 | 32.168 |
| Urgent 4 MiB | 178.73 | 47.401 | 20.540 | 1 | 40.913 |
| Urgent 8 MiB | 177.29 | 68.897 | 42.767 | 5 | 63.506 |
| Adaptive low 0 | 157.74 | 28.834 | 17.068 | 0 | 27.777 |
| Adaptive low 2 | 147.05 | 119.239 | 19.022 | 0 | 21.810 |
| Adaptive low 4 | 163.83 | 8.917 | 12.586 | 0 | 31.761 |

## Sequential — 180 MB/s

![Throughput](charts/io05-seq-180-throughput.svg)

![Stalls](charts/io05-seq-180-stall.svg)

![Worst stalls](charts/io05-seq-180-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 131.51 | 523.223 | 48.910 | 10 | 5.941 |
| LAN only (4 lanes) | 115.38 | 822.050 | 17.396 | 0 | 23.323 |
| Reserve 4 MiB | 217.26 | 18.969 | 31.012 | 1 | 49.732 |
| Reserve 8 MiB | 231.19 | 2.236 | 8.944 | 0 | 82.015 |
| Urgent 04 | 229.41 | 24.667 | 29.339 | 2 | 81.953 |
| Urgent 1 MiB | 176.08 | 38.979 | 11.659 | 0 | 22.992 |
| Urgent 2 MiB | 198.31 | 36.606 | 106.974 | 1 | 27.131 |
| Urgent 4 MiB | 222.05 | 14.558 | 23.066 | 1 | 41.177 |
| Urgent 8 MiB | 237.16 | 44.662 | 62.668 | 4 | 72.205 |
| Adaptive low 0 | 208.06 | 9.526 | 25.617 | 1 | 37.514 |
| Adaptive low 2 | 189.14 | 20.954 | 11.473 | 0 | 34.593 |
| Adaptive low 4 | 206.53 | 8.453 | 18.147 | 0 | 36.983 |

## Shuffled — 180 MB/s

![Throughput](charts/io05-shuffle-180-throughput.svg)

![Stalls](charts/io05-shuffle-180-stall.svg)

![Worst stalls](charts/io05-shuffle-180-worst.svg)

| Mode | MB/s | Stall ms | Worst ms | Over 20 ms | Service P95 ms |
|---|---:|---:|---:|---:|---:|
| USB only | 49.45 | 4078.069 | 41.734 | 128 | 23.495 |
| LAN only (4 lanes) | 113.97 | 853.693 | 32.272 | 7 | 29.516 |
| Reserve 4 MiB | 182.61 | 125.088 | 29.149 | 4 | 40.781 |
| Reserve 8 MiB | 200.18 | 81.240 | 54.063 | 4 | 72.246 |
| Urgent 04 | 187.53 | 78.322 | 50.238 | 4 | 56.633 |
| Urgent 1 MiB | 159.18 | 194.225 | 15.658 | 0 | 30.039 |
| Urgent 2 MiB | 174.93 | 111.062 | 16.597 | 0 | 32.168 |
| Urgent 4 MiB | 178.73 | 136.593 | 21.365 | 2 | 40.913 |
| Urgent 8 MiB | 177.29 | 153.988 | 43.634 | 6 | 63.506 |
| Adaptive low 0 | 157.74 | 208.050 | 19.547 | 0 | 27.777 |
| Adaptive low 2 | 147.05 | 344.161 | 20.528 | 1 | 21.810 |
| Adaptive low 4 | 163.83 | 136.364 | 16.803 | 0 | 31.761 |

