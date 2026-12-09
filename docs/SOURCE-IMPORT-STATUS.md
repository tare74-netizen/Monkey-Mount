# RC2 source import status

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

Private release preparation — 8 December 2026.

The reviewed source snapshot is ready for import into a separate review branch. It preserves the tested RC2 runtime source, platform code, both network AMPR source trees and Go application source. The build directory layout has deliberately not been reorganized.

## Archive

- Filename: `Monkey-Mount-v4.4-RC2-SOURCE-REVIEW.zip`
- Files: 436
- SHA-256: `3aeb29d1e34ea04381caa4574ed949e6ec1b5c12bc3b6e8b333cd293156b1d90`
- Original development archive SHA-256: `4159966d41cd17bbe2c1990f9d9b1482735be102c796d7acb9d5132c3a0e0cfc`

The archive is maintained separately until imported; it is not attached to this repository or published as a release asset yet.

## Validation

- Original console and server manifests passed.
- Retained runtime and server code matched the original RC2 bytes. Only synthetic test fixture names and a test address assertion were changed, alongside packaging/documentation changes.
- 20 current console management and Python BNP2 tests passed.
- Go 1.23.2 unit tests and go vet passed.
- Linux x64 and Linux ARM64 headless / Windows x64 desktop builds succeeded.
- Five Linux x64 integration tests against the reference BNP2 server passed.
- All six locally withheld inputs were successfully restored from the original archive and verified against the reconstructed console manifest.
- The new console ELF was not built here. Windows/ARM64 runtime testing and Linux GTK desktop testing were not performed in this review.

The historical full development test report (96 passed, 2 failed, 4 skipped) remains distinct from this reduced review suite.

## Distribution controls

The import excludes six inherited SPRX binaries, all prebuilt server executables, old experimental archives, historic logs, obsolete deployment helpers, old UI snapshots and historical tests tied to omitted files. The corresponding source and license notices for retained source trees are preserved. The six required local build inputs are listed with exact hashes; they are not included in the review ZIP. A maintainer-only restoration helper verifies the existing original archive before restoring them locally. Do not commit the restored binaries.

The existing icon, mascot and inherited Kraken artwork were visually reviewed. Rights to redistribute the artwork, exact upstream source correspondence for binary inputs, dependency notices and final ELF inspection are still open release gates.

The source review branch must be rebuilt and tested before merging. Keep this repository private. No public release or tag is created by this import.
