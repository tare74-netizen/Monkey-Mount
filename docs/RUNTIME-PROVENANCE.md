# Runtime provenance — v4.4 SourceGuard RC2

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

Audit date: 2026-12-08. Private release review; not a redistribution approval.

## Inherited local runtime binary fingerprints

SHA-256 was computed from the six embedded SPRX files in five project archives: 4.2 NativeGuard, 4.3 Network RC2.1, 4.4 Preview 1, 4.4 RC1 and 4.4 RC2. All six files were byte-identical across the five snapshots.

Independent tagged upstream checksum manifests were subsequently retrieved from GitHub and compared to those computed fingerprints. All six match. This provides evidence that the files correspond to the upstream binary identities recorded by Kraken/Dump Forge, rather than a Monkey-modified local runtime. It does not by itself prove a reproducible source-to-binary build or verify a release signature.

| File in RC2 | Version | SHA-256 | Upstream manifest |
| --- | --- | --- | --- |
| libSceAmpr.sprx | 0.5.0 | 7379e49953d8f14f26b45ff06a863ecea56aa90a60ba3d5a375f61c52618a174 | Kraken v0.3.1 |
| libSceAmpr-0.5.1.sprx | 0.5.1 | 7ca61afc444f0b44d2f005506dde16cb43e74dae4b1e045323b291b8db1c3d5d | Dump Forge v0.6.0, named libSceAmpr.sprx upstream |
| libScePlayGo.sprx | 0.6 | f5fdb0ed6cc7413e6dcac79a62e0efd8cfbae04cca0bf932e7a741aed850d213 | Kraken v0.3.1 |
| libSceAppContent.sprx | 0.3 | 53e485e22970c693ab70c05bd78b8f627442ed41ca9a49692b38615046494a6b | Kraken v0.3.1 |
| libSceGameUpdate.sprx | 0.3 | 1e31ddbe4809b7c5ec117e9b7e1227befe757c31d1f5f73e6c7d5a3d2d238973 | Kraken v0.3.1 |
| libSceNpEntitlementAccess.sprx | 0.3 | 3f1826f20e174ff0f7aaa8d7f3f7e386dfcca1136c9e4c0e72a49e041c0b1488 | Kraken v0.3.1 |

Retrieved manifest Git blob identities:

- [Kraken AMPR](https://github.com/quer3q/kraken-mount/blob/v0.3.1/vendor/ampr-emu-ng/SHA256SUMS): 31535aa7121ec0b923d8a858c6f6e2cd547f11a8.
- [Kraken PlayGo](https://github.com/quer3q/kraken-mount/blob/v0.3.1/vendor/pgo_stub/SHA256SUMS): 25d374a7c9f25cc5eef3bb68d86eb7ce53a6d400.
- [Kraken DLC Emulator](https://github.com/quer3q/kraken-mount/blob/v0.3.1/vendor/dlc_emu/SHA256SUMS): 707f9c51c9a07c110bf4bf1749d03f5b7865c8c9.
- [Dump Forge AMPR](https://github.com/quer3q/ps5-dump-forge/blob/v0.6.0/vendor/ampr-emu-ng/SHA256SUMS): ce4a132dd3306bb6fc092c4399353d5965fe622a.

The debug variants listed in upstream manifests are not RC2 build inputs.

## Modified network AMPR source

The current RC2 source trees were compared byte-for-byte to separately supplied AMPR 0.5.1 and 0.5.2 source archives. The original development archives were the initial baseline. Independent Git blob comparisons of the reviewed build commit a522a390ad31b2e543a9a770e461517b55eb079c against upstream commits e1789c11bf36c2f4e9b67c5452935c1816674a2c (0.5.1) and ae5e1d1ec6834a4bdc8daf8f9990292f093db0fb (0.5.2) subsequently confirmed 142 identical, six modified, three added and zero removed files in each reviewed network tree.

| Version | Baseline files | Identical | Modified | Added | Removed |
| --- | ---: | ---: | ---: | ---: | ---: |
| 0.5.1 | 148 | 142 | 6 | 4 | 0 |
| 0.5.2 | 148 | 142 | 6 | 3 | 0 |

Six modified paths in both trees: crates/ampr-format/src/lib.rs, crates/ampr-sys/src/rt/exports.rs, crates/ampr-sys/src/rt/mod.rs, crates/ampr-sys/src/rt/pack/window_aio.rs, crates/ampr-sys/src/rt/tune.rs and tools/generate_payload_exports.py.

Three additional source paths in both trees: crates/ampr-format/src/banana_wire.rs, crates/ampr-sys/src/rt/banana_network/conn.rs, crates/ampr-sys/src/rt/banana_network/mod.rs. Version 0.5.1 also contains an exports.rs.orig backup in the original development archive; it is not an additional runtime implementation.

The reviewed source export preserves the modified build inputs. Do not substitute upstream AMPR for either network tree. Do not silently upgrade local runtime binaries or select latest releases.

## Remaining build and release gates

1. Six inherited binary identities and their pinned upstream source snapshots are preserved and checksum-verified. Matching published fingerprints resolves binary identity, not all source, toolchain or redistribution questions.
2. Check any external/proprietary SDK dependency in the upstream compatibility-module build recipes. Do not distribute proprietary SDK contents. Document prerequisites honestly; distinguish building Monkey from independently rebuilding every upstream binary.
3. The maintainer successfully ran scripts/prepare-upstream-inputs.py --fetch to retrieve and verify all six exact inputs, built the reviewed checkout, and reported the new console ELF works as before on physical hardware. The original private archive is no longer required to retrieve these six files. The exact upstream module build and redistribution review remains open.
4. Tested ELF SHA-256 95a69edb8d1a5bc80eda32d803fb7dc422e907d4128724a3ac566166c5f44f6b; network module fingerprints and private release asset hashes are recorded in RC2-DISTRIBUTION-AUDIT.md and RC2-ARTIFACT-INVENTORY.md. Build timestamps/toolchain and dependency availability may differ; no bit-for-bit reproducibility claim is made.
5. Keep the repository private until release gates are closed. Do not publish an incomplete source release or replace validated components just to simplify packaging.
