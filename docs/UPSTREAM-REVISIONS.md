# Pinned upstream revisions — RC2

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

The following commit identities were retrieved from GitHub's commit endpoints for the named tags. They complement [RUNTIME-PROVENANCE.md](RUNTIME-PROVENANCE.md); they are not evidence of independently reproduced binaries.

| Upstream | Tag | Commit |
| --- | --- | --- |
| [Kraken Mount](https://github.com/quer3q/kraken-mount/tree/387e665f6372e1a11ae834c52e6f77ce99b2012b) | v0.3.1 | 387e665f6372e1a11ae834c52e6f77ce99b2012b |
| [AMPR](https://github.com/quer3q/ampr-emu-ng/tree/d20210e224871864bee0888193c7c1062890639c) | v0.5.0 | d20210e224871864bee0888193c7c1062890639c |
| [AMPR](https://github.com/quer3q/ampr-emu-ng/tree/e1789c11bf36c2f4e9b67c5452935c1816674a2c) | v0.5.1 | e1789c11bf36c2f4e9b67c5452935c1816674a2c |
| [PlayGo Stub](https://github.com/drakmor/pgo_stub/tree/c95dec77756342fc150d4aec76bcf1d48c913b2b) | 0.6 | c95dec77756342fc150d4aec76bcf1d48c913b2b |
| [DLC Emulator](https://github.com/drakmor/dlc_emu/tree/43ae9aa406214d04cbb54c409e712ceb64f1f867) | 0.3 | 43ae9aa406214d04cbb54c409e712ceb64f1f867 |
| [Dump Forge](https://github.com/quer3q/ps5-dump-forge/tree/1ad9c12215e0e11036b4b72cd21f7e2e6c5ca806) | v0.6.0 | 1ad9c12215e0e11036b4b72cd21f7e2e6c5ca806 |

Release asset metadata independently confirms the local AMPR 0.5.0, AMPR 0.5.1 and PlayGo 0.6 digests recorded in RUNTIME-PROVENANCE.md. The DLC release is an archive; its individual file identities match the Kraken vendor manifest. The release archive itself has not been independently unpacked in this step.

## Toolchain constraints

The tagged AMPR 0.5.0 and 0.5.1 Dockerfiles have identical Git blob identity 059bd02fa51803471d65933a948e99c9e4b4e0fd. Both specify Rust 1.100.0, LLVM 19 and open-source PS5 Payload SDK v0.45, with pinned container base and SDK archive hashes.

The pinned PlayGo project uses MSBuild/Prospero configurations and references Prospero SDK 2.000 in its vcxproj. The pinned DLC Emulator's msbuild/Dlc.Common.props likewise references Prospero SDK 2.000. Their build recipes are available, but independently building these exact inherited binaries using only publicly available tools is not established. Do not redistribute proprietary SDK contents or claim that the full stack has been rebuilt with a public toolchain.

Monkey's two modified network AMPR trees must remain the reviewed project source trees, not replacements from the upstream tags. The standalone Go host server does not depend on these console modules.

Before public release, verify corresponding source and redistribution obligations for the inherited components, preserve exact notices and record a successful clean build and test. Pinning source revisions and matching published hashes does not close every licensing or build gate.
