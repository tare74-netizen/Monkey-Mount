# Clean build validation — 2026-12-08

The private review branch `review/rc2-source` was successfully pushed from the maintainer's WSL environment. The maintainer then reported successful verification of SOURCE-SHA256SUMS followed by live HTTPS retrieval of all six inherited runtime inputs using scripts/prepare-upstream-inputs.py --fetch.

All six passed size, SHA-256 and upstream Git blob verification. No files from the original private development archive were needed for this preparation step.

Next: run build-all.sh on the review checkout, capture build logs and artifact SHA-256 values, and test the resulting console ELF on hardware. The review source manifest differs from the original development archive, so the build ID will differ. A successful dependency preparation does not establish a successful full build, reproducible ELF or redistribution approval.

Keep locally retrieved binary inputs and generated outputs out of Git. The repository remains private pending complete release review.
