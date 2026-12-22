# Monkey IO 0.2
Run bash build.sh with PS5_PAYLOAD_SDK set. Optional OLD_SETTINGS is an absolute path to a trusted prior 0.1 settings.h (same server and library). Otherwise configure.py queries BNP2 or walks SSD_ROOT. Default 256 MiB per pass. Use python3 results.py HOST to download the newest 0.2 log and CSV via anonymous FTP port 2121.

The standalone benchmark reads USB and BNP2 sources only. It creates exclusive /data/monkey-io02-* output files. It checks the index and one reserved chunk before timing. It skips 128 MiB and separates 40 sorted physical block ranges by at least 4 MiB. Allow 11 GiB packed data. Each first read is followed by a repeat. Two rounds reverse mode order. First reads may still hit caches. Ranges differ in compression and layout. Shuffle operates on groups of eight. Each trial checks total bytes and jobs. Logs include approximate one-second throughput samples after each trial.

bpu_merge uses coalesced POSIX pread in C. free_plain keeps individual USB reads while free coalesces them. Both use two USB and two LAN workers. No kernel driver, Rust runtime or decompression. No game mounting. Host tests use scaled synthetic data and a mock server.
