# AMPR upstream release provenance

Audit date: 2026-12-12. Scope: original upstream release metadata, not Banana Network derivatives.

The four stored release digest entries on this development branch were compared with the SHA-256 asset metadata published by the upstream developer, quer3q. All four entries matched.

| Release | Published (UTC date) | Release asset size (bytes) | SHA-256 |
| --- | --- | ---: | --- |
| [0.5.0](https://github.com/quer3q/ampr-emu-ng/releases/tag/v0.5.0) | 2026-11-20 | 715264 | `7379e49953d8f14f26b45ff06a863ecea56aa90a60ba3d5a375f61c52618a174` |
| [0.5.1](https://github.com/quer3q/ampr-emu-ng/releases/tag/v0.5.1) | 2026-11-23 | 706976 | `7ca61afc444f0b44d2f005506dde16cb43e74dae4b1e045323b291b8db1c3d5d` |
| [0.5.2](https://github.com/quer3q/ampr-emu-ng/releases/tag/v0.5.2) | 2026-12-05 | 707568 | `149c46321d93d24cda4833c9892228bc1c3ae94cc623390a55360ce4d524d1d4` |
| [0.5.3](https://github.com/quer3q/ampr-emu-ng/releases/tag/v0.5.3) | 2026-12-10 | 708144 | `742f22b7c9993d7ab2462c45aeccb12a8b511ed29d169793cf6b0414e31cd428` |

## Upstream release notes

- 0.5.0: read performance, memory consumption and index loading improvements.
- 0.5.1: overlapping read batches and a larger disk-read worker pool.
- 0.5.2: file-descriptor pressure reduction for unpacked content.
- 0.5.3: read-only file behavior corrections and debug diagnostic improvements.

## License and verification scope

The upstream [0.5.2 license](https://github.com/quer3q/ampr-emu-ng/blob/v0.5.2/LICENSE) and [0.5.3 license](https://github.com/quer3q/ampr-emu-ng/blob/v0.5.3/LICENSE) contain the GNU GPL version 3 text. Redistribution obligations, including corresponding source requirements where applicable, must be assessed before shipping binaries.

This audit compares recorded digest strings with upstream release metadata; it does not independently hash downloaded binary bytes, attest publisher identity, or verify platform ABI compatibility. Version numbers do not establish equivalence between modified network derivatives and upstream releases.

The 0.5.2 and 0.5.3 entries introduced in commit f0dd83f are dependency metadata only. No new binary, runtime integration, selector, or console build is established by this audit.

## Network derivative inventory

Audit date: 2026-12-12. This is a source inventory, not a binary or runtime integration.

| Declared AMPR version | Network derivative present in audited branch | Verification |
| --- | --- | --- |
| 0.5.0 | Not found | No version-specific source tree or build entry identified |
| 0.5.1 | Present | Version declared in ampr-sys Cargo.toml |
| 0.5.2 | Present | Version declared in ampr-sys Cargo.toml |
| 0.5.3 | Not found | No version-specific source tree or build entry identified |

The two existing network workspaces declare GPL-3.0-or-later. Their modified binaries cannot be authenticated using original upstream release asset digests. The upstream 0.5.2 file-descriptor fix and 0.5.3 read-only behavior fix are reported in release notes; their presence in a modified derivative is not established by this inventory.

No new network derivative, protocol change, binary artifact, integration or performance measurement is produced by this audit.
