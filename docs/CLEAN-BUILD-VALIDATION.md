# Clean build validation — 2026-12-08

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

The private review branch `review/rc2-source` was successfully pushed from the maintainer's WSL environment. The maintainer then reported successful verification of SOURCE-SHA256SUMS followed by live HTTPS retrieval of all six inherited runtime inputs using scripts/prepare-upstream-inputs.py --fetch.

All six passed size, SHA-256 and upstream Git blob verification. No files from the original private development archive were needed for this preparation step.

Next: run build-all.sh on the review checkout, capture build logs and artifact SHA-256 values, and test the resulting console ELF on hardware. The review source manifest differs from the original development archive, so the build ID will differ. A successful dependency preparation does not establish a successful full build, reproducible ELF or redistribution approval.

Keep locally retrieved binary inputs and generated outputs out of Git. This paragraph records the historical private review stage. The repository and RC3.1 pre-release are now public.

## RC3.1 host validation — 2026-12-09

The maintainer reported a fresh main checkout at `60d59b31f5eaa0c1615cb15168455ae099556731`. SOURCE-SHA256SUMS verification and Go unit tests passed. All four host targets built successfully using Go 1.23.0, and GTK library dependencies resolved in the WSL test environment. The tracked working tree remained clean. The local host build is not a new console build or a byte-for-byte reproduction of the published archives.
