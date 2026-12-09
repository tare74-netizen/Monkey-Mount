# RC2 download preparation — private review

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

This is staging only, not a release approval. Keep the repository private. Do not tag or publish until the hardware, artifact inspection, corresponding source and licensing gates are complete.

## Verified maintainer results (2026-12-08)

- Review branch source manifest verification succeeded in WSL.
- All six inherited runtime inputs were retrieved via pinned upstream HTTPS URLs and passed size, SHA-256 and Git blob checks.
- With a compatible Go toolchain, the root build-all.sh completed, including the three default server targets and the console release build.
- Console build ID: `20261208T180912Z-947ac1666d4c`.
- Console build success marker: MONKEY_KRAKEN_HOME_UNINSTALL_BUILD_OK.
- On 2026-12-08 the maintainer reported that the newly built GitHub ELF works as before on the physical console. This is a general functional observation, not an exhaustive regression test. The maintainer subsequently built the optional GTK desktop target and successfully staged all five executable targets, the PS5 ZIP, the private source-review archive and build provenance. On 2026-12-08 the maintainer reported all eight staged file checksum checks passed (including the GTK archive). Initial artifact hashes are recorded in RC2-ARTIFACT-INVENTORY.md. After the private-path scan, the maintainer rebuilt all four host binaries with GOFLAGS=-trimpath and confirmed zero matches for the tested private path prefixes. The tested console ELF hash was unchanged. Updated archive hashes and host runtime validation remain open.

## Stage the existing build without changing the source checkout

From the repository root used for the successful build, fetch the packaging helper from the review branch without checking out or merging new commits:

```sh
git fetch origin review/rc2-source
git show FETCH_HEAD:scripts/stage-rc2-downloads.py > /tmp/monkey-stage-rc2.py
git show FETCH_HEAD:licenses/GO-1.24.13-LICENSE.txt > /tmp/monkey-go-license.txt
python3 /tmp/monkey-stage-rc2.py --root "$PWD" --build-id 20261208T180912Z-947ac1666d4c --include-gtk --go-license /tmp/monkey-go-license.txt
```

The Python helper checks the original source manifest, the expected build ID, the console ELF hash sidecar and the server Go target metadata. It stages private copies, usage notes, existing notices, build provenance, a checkout source-review archive and a SHA-256 inventory in `build/rc2-downloads-private/`. It refuses to overwrite an existing staging directory. The helper was run successfully on the maintainer's actual build outputs, including --include-gtk; all eight staged file checksums passed. The revised helper additionally checks the exact Go license blob, trimmed build metadata and normalizes archive owner/mode information. It has not yet been run on the rebuilt binaries. Move the previous staging directory aside before rerunning. This validates staging, not distribution approval.

Planned assets:

- Monkey-Mount-v4.4-RC2.elf (direct loader download)
- Monkey-Mount-v4.4-RC2-PS5.zip (payload and documentation)
- Monkey-Network-Server-v1.2.0-Windows-x64.zip
- Monkey-Network-Server-v1.2.0-Linux-x64.tar.gz
- Monkey-Network-Server-v1.2.0-Linux-ARM64.tar.gz
- Optional Monkey-Network-Server-v1.2.0-Linux-Desktop-x64.tar.gz (GTK3, only after build and test)
- BUILD-PROVENANCE.txt and SHA256SUMS.txt

The source-review archive is for private inspection and is not yet a complete corresponding-source distribution. The Go license reference, retained upstream notices and COPYING texts are not a completed dependency audit. Do not upload these candidates for public distribution until those checks have passed.

## Release plan

Proposed tag: v4.4-rc2. Mark as a pre-release, not stable. Release source and server together under Monkey Mount, with the exact source revision corresponding to the tested artifacts. GitHub generates source ZIP and tarball links for the final tag; these do not replace any additional corresponding-source obligations.

A private draft release can be prepared with GitHub CLI after the local assets and hashes have been checked. Do not change visibility or publish automatically. The staging helper never uploads, tags, deploys or modifies runtime code. Review and reconcile the main branch documentation before selecting the final tag target.
