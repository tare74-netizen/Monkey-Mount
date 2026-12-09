# RC3.1 candidate review record

The maintainer selected RC3.1 on 2026-12-09 local time (2026-12-08 UTC). Retain the exact tested checkout and original artifact rather than rebuilding solely to rename the version.

## Reported build identity

- Version: 4.4-sourceguard-rc3.1
- Source commit: 577d8897221cfc59457e96cba309e8004dcbd8ec
- Build ID: 20261208T222138Z-d5f1df07dedd
- SHA-256 reported by maintainer: 5a9970c0ad91363797c4fe9091e2cf89c523e53dec5adab481be842bd4570f76
- Build completed successfully according to the supplied terminal output.
- Physical hardware: the maintainer reported RC3 working as intended and approved the RC3.1 visual appearance. This does not establish that every compatibility or interruption test passed.

## Changes in this candidate

- Unified library entries for matching verified title IDs, with separate source identities.
- Compact per-source settings and network status presentation.
- Retained original settings storage and existing source ownership checks.
- No changes to the host server version (1.2.0) in the RC3.1 interface adjustment.

## Remaining review

GitHub reports 19 uploaded assets for the RC3.1 pre-release. Its reported ELF SHA-256 matches the maintainer-tested hash above; all four host package digests match the historical RC2 assets. The exact source-review archive and license notices are uploaded. This verifies asset metadata and transfer identity, not binary contents or complete corresponding source. The RC2 draft and assets remain intact. Do not mix RC2 console artifact checksums with the RC3.1 build identity. The source repository and binary pre-release are now public (published 2026-12-09 at 00:00:32 UTC). Publication and the remaining corresponding-source, notice, privacy and hardware checks are separate matters. Preserve historical RC2 records separately.

## Clean host build confirmation

On 2026-12-09 the maintainer reported a fresh main checkout at `60d59b31f5eaa0c1615cb15168455ae099556731`, verified source hashes and successful host unit tests and all four host builds using Go 1.23.0. GTK dependencies resolved in the test environment. The tracked working tree remained clean. These local host binaries are not claimed to be byte-identical to the previously published host archives. The release tag retains the original artifact build revision.

Network interruption recovery and launch notifications remain future development items, not validated features of this candidate.
