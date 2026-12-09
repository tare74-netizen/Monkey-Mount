# Source review validation — 8 December 2026

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

The source export is derived from the exact RC2 development archive (SHA-256 `4159966d41cd17bbe2c1990f9d9b1482735be102c796d7acb9d5132c3a0e0cfc`). This is a private review snapshot, not a public release or a replacement for the tested console build.

| Check | Result |
| --- | --- |
| Original console and server SHA-256 manifests | Passed |
| Byte comparison of retained runtime source, active platform code, network AMPR sources, Go application code and embedded assets | Identical to RC2 |
| Current SourceGuard and Python BNP2 tests | 20 passed |
| Go unit tests and go vet (Go 1.23.2 Linux x64) | Passed |
| Linux x64 and Linux ARM64 headless / Windows x64 desktop builds | Passed |
| Real Linux x64 BNP2 and dashboard compatibility tests against reference Python implementation | 5 passed |
| Private local input restoration and reconstructed console manifest | Passed |
| Active shell script syntax | Passed |
| Artwork | Five retained image files visually reviewed; artwork/trademark rights still need confirmation |
| New console ELF build | Not run (Docker/Rust unavailable here) |
| Windows/ARM64 runtime and Linux GTK desktop | Not tested in this review |

No new console ELF or host binaries are supplied in the source snapshot. The previous full development test report (96 passed, 2 failed, 4 skipped) remains a separate historical result; 20 current tests do not imply those historical failures were fixed. The original RC2 build and the maintainer's physical gameplay observations remain the baseline. A rebuild from the cleaned tree has a different manifest and will generate a new build identifier.
