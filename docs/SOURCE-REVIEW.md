# RC2 source review snapshot

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

Private review only. The runtime source and graphics are copied from the tested RC2 development archive without functional changes. This is not a public release or a self-contained executable distribution.

## Layout

- `MonkeyMount-v44-SOURCEGUARD-RC2/`: console source, modified Kraken, both network AMPR source trees, local runtime metadata, current tests and build recipes.
- `Monkey-Network-Server-v1.2.0/source/`: Go server source and tests; no prebuilt server executables.
- `licenses/`: preserved notices and SHA-256 inventory of six omitted upstream binary inputs. The upstream license texts remain at their original paths.

Historical logs, obsolete deployment helpers, old UI snapshots, historical integration scripts and patch snapshots, old tests coupled to removed historical files, the old experiment ZIP and server screenshot are not included. The original development archive remains unchanged. Two synthetic test fixture folder names were changed to `Sample Homebrew Title`, and a negative test for a specific private LAN address was generalized. A stale historical graphics comparison was omitted. The original source provenance is retained as a dated historical record; current review results are in this document and SOURCE-REVIEW-TESTS.md. Upstream technical references and notices were retained. No game assets or console firmware are intended to be distributed. All five retained image copies were visually reviewed (three unique artworks). They are the existing Monkey icon, mascot and inherited Kraken logo. The upstream logo contains platform-style controller symbols and must be reviewed for artwork/trademark rights before public distribution. A final audit of SDK/link inputs remains required.

## Verify and build

Run `sha256sum -c --quiet SOURCE-SHA256SUMS` from the root of this snapshot. This verifies the actual source export. The console subdirectory `SHA256SUMS` additionally includes the six expected local build inputs. These are deliberately absent until their corresponding source and redistribution rights have been reviewed. Do not substitute newer versions or disable hash checks.

For the project maintainer's private local build only, `python3 restore-local-inputs.py /path/to/Monkey-Mount-v4.4-SourceGuard-RC2-ALL.zip` restores those six files from the exact original development archive, after verifying the archive and each input hash. This helper is not a distribution mechanism. Then use `bash build-all.sh`, or the existing console/server scripts separately. The source manifest differs from the original RC2 manifest, so the generated build ID will differ. A new complete console build and hardware regression test remain required.

The full historical test report (96 passed, 2 failed, 4 skipped) refers to the original development archive, not this reduced export. Run the current tests from the console directory with `python3 -m unittest discover -s tests -v`.

## Release gates

Confirm exact source, build scripts and upstream tags for local AMPR 0.5.0 / 0.5.1, pgo_stub 0.6 and dlc_emu 0.3; verify hashes against official releases. Review exact SDK and dependency notices, the compiled ELF and server assets, and the full source export before any public release. The included GPL notices and full GPL text are not a certification of compliance.
