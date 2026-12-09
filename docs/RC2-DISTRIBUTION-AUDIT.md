# RC2 distribution audit — open items

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

Private review, 2026-12-08. This is a technical review, not legal certification or permission to publish.

## Confirmed

- Build checkout a522a390ad31b2e543a9a770e461517b55eb079c exists. Maintainer-reported SHA-256 values and Go build metadata are recorded in [RC2-ARTIFACT-INVENTORY.md](RC2-ARTIFACT-INVENTORY.md).
- Console Dockerfile pins Rust 1.99.0, PS5 Payload SDK v0.43 and SQLite 3.46.1. Network AMPR Dockerfile pins Rust 1.100.0 and SDK v0.45.
- Both [SDK v0.43 README](https://github.com/ps5-payload-dev/sdk/blob/v0.43/README.md#license) and [v0.45 README](https://github.com/ps5-payload-dev/sdk/blob/v0.45/README.md#license) identify GPLv3-or-later as the default with BSD terms for FreeBSD includes and per-file exceptions. SDK source and applicable individual notices must be accounted for, including linked components; do not assume the SDK is only a compiler.
- Retrieved GPLv3 license texts for [AMPR 0.5.0](https://github.com/quer3q/ampr-emu-ng/blob/v0.5.0/LICENSE), [PlayGo 0.6](https://github.com/drakmor/pgo_stub/blob/0.6/LICENSE) and [DLC 0.3](https://github.com/drakmor/dlc_emu/blob/0.3/LICENSE). Exact source refs and limits are in UPSTREAM-REVISIONS.md. Official binary hash matching does not alone establish full corresponding source or proprietary SDK redistribution rights.
- The reviewed console Cargo.lock versions match the named directly linked crate versions in the retained Kraken notices. These notices do not alone cover the two additional network AMPR builds. Both AMPR lockfiles also list crc32fast, iced-x86, lz4_flex, spin, zstd-sys and other dependencies; determine which are actually linked and retain their applicable license notices and source.
- Host binaries report Go 1.24.13. Three are CGO-disabled; GTK is CGO-enabled. Verify the actual toolchain's LICENSE, relevant additional Go source notices and GTK linkage. Do not bundle system shared libraries unless necessary and reviewed.

## Remaining

1. Inspect actual ELF and both generated network SPRX headers, dynamic dependencies, hashes, SDK-linked material and embedded assets. Header inspection is an initial check, not conclusive provenance.
2. Preserve exact corresponding source and build instructions for inherited modules, SDK code and other components as required; verify any per-file notices and any proprietary SDK constraints. Do not include proprietary SDK packages or console system files.
3. Review both AMPR dependency trees, SDK notices, Go standard library notices, and artwork rights. Update package notices without changing validated executables.
4. Verify no private information or credentials in the export or final package. Retain original notices and attribution. Test host runtime targets as available and describe remaining limits.
5. Ensure equivalent access to the complete corresponding source alongside downloads under GPLv3 section 6(d); a separate server is permitted under the conditions of that section but availability remains the distributor's responsibility. See https://www.gnu.org/licenses/gpl-3.0.html and https://www.gnu.org/licenses/gpl-faq.html.
6. Repackage with final notices, rehash the archives, retain the tested ELF hash, and only then prepare the release tag/draft and visibility decision.

No runtime source is changed by this audit.

## Maintainer binary inspection — 2026-12-08

The supplied file/readelf output identifies a console ELF64 x86-64 PIE, Windows x64 GUI PE32+, static Linux x64 and ARM64 ELF binaries, and dynamic Linux GTK3 x64 ELF. The GTK target declares libgtk-3.so.0, libgobject-2.0.so.0, libglib-2.0.so.0 and libc.so.6. No conclusion about statically embedded components follows solely from dynamic library entries. Git status was clean.

Network module SHA-256 values as reported:
- 0.5.2: 614e2b0db68baa953afae0e51490b03265fa25f956c1b59d04370ea6240cec03
- 0.5.1: 404fea8f2179d81c74a1fc8df3b378a48cb27f841fb4a8423e897587d6743559

readelf rejected the wrapped SPRX files. The reviewed AMPR Makefile explicitly creates the SPRX from the raw PRX using make_fself.py; verify_payload_prx.py checks FSELF magic 4f153d1d and the enclosed ELF. Inspect the raw PRX and compare the staged SPRX to the build output; no rebuild is required for this check.

The Ubuntu-packaged Go toolchain has no LICENSE at GOROOT/LICENSE. The exact upstream [Go 1.24.13 license](https://github.com/golang/go/blob/go1.24.13/LICENSE) was retrieved and preserved in [licenses/GO-1.24.13-LICENSE.txt](../licenses/GO-1.24.13-LICENSE.txt). Its wording differs from the earlier generic reference. Include the exact notice in future server packages and inspect any additional applicable notices. The original source manifest and runtime are unchanged.

The Linux server files contain debug information; check for local build paths in all host executables before distribution. If paths are present, rebuild only affected host binaries with appropriate path remapping and regenerate package hashes. Do not modify the tested console ELF for this purpose.

## Host build path check

The maintainer reported the expected FSELF magic 4f153d1d in all five inspected libSceAmpr.sprx copies. The string scan for private path prefixes returned 4 matches in Windows x64, 4 in GTK x64, 3 in Linux ARM64 and 3 in Linux x64. These are counts of matching strings, not necessarily unique paths. Rebuild only the host targets with Go -trimpath, repeat the path check, verify the host build metadata, and regenerate host packages and checksums. Preserve the existing tested console ELF and its recorded SHA-256. Do not treat this remediation as closure of the remaining licensing gates.

The maintainer subsequently ran GOFLAGS=-trimpath MONKEY_BUILD_GTK=1 bash build-servers.sh. Go tests passed, all four binaries returned zero matches for the tested private path prefixes, and the console ELF retained SHA-256 95a69edb8d1a5bc80eda32d803fb7dc422e907d4128724a3ac566166c5f44f6b. This is a targeted privacy check, not a comprehensive absence-of-private-data proof. The revised staging helper also removes local ownership information from binary tar archives and includes the exact Go license. Regenerate and verify the download hashes.

## Pinned upstream source preservation

On 2026-12-08 the maintainer reported successful execution of scripts/collect-rc2-upstream-source.py. All six pinned Git source archives and their review inventory passed SHA-256 verification. SDK v0.43 is pinned to d9c9519116944a7f1c22d262012c53b80b3520b7 and SDK v0.45 to a7685ce8e97ce1f8a4f38253a41d54241c9124f1. Archives are staged locally for private review; the inventory and actual contents have not yet been reviewed for tracked binary objects, submodules, missing dependencies and redistribution constraints. This is source preservation, not a complete corresponding-source determination.

## Upstream archive inventory — 2026-12-08

The maintainer supplied the following verified archive fingerprints (private source review only):

| Component | SHA-256 |
| --- | --- |
| AMPR 0.5.0 | 87946ae5a74ee37110d09f03c7bf52bdaecf30e7cefb9061d86f986be9095297 |
| AMPR 0.5.1 | c152fe07d09ad5a3afe9e72372f4823467e6e28c1652bf8431dbed6c9d8b7a2c |
| PlayGo 0.6 | 88f94e306ac603529da0adbe02f11fb2a41f32ec6f145d4901c6e93cf8147a65 |
| DLC 0.3 | fb781789251e648e0607f0da2b1c14612e52c0569d2002624137c0e9cf813d24 |
| SDK 0.43 | ef2a8f19749960cbc328172fd6dfc8c858d78e1f56b98ea922d9e099aca2fac9 |
| SDK 0.45 | 564f5f7ea7244d326d8826951fd9693e039c67d9b46ff109adc8d6b47aadd6cf |

The extension-based inventory reports no matching tracked binary/archive paths or submodules, and lists LICENSE in all six snapshots plus the FreeBSD copyright header in both SDK snapshots. This limited filename scan is not a comprehensive binary/content or licensing inspection. Total archive size reported approximately 7.9 MiB. Source preservation is complete for these six pinned trees; remaining dependency notices, correspondence and distribution checks stay open.

A draft in the still-private repository may be used for internal staging only. Do not publish, make public, or distribute the review archives until the release gates have been closed. The final public source and notices may require additional assets and regenerated archive hashes.

## Registry dependency source collection — 2026-12-08

The maintainer supplied successful output from collect-rc2-dependencies.py. Sixty distinct locked registry archives were collected and checked against Cargo.lock SHA-256 values, including the two Rust standard-library lockfiles. The report lists six archives without a separately named notice file: fortanix-sgx-abi 0.6.1 (MPL-2.0), iced-x86 1.22.0 (MIT), r-efi 5.3.0 and r-efi-alloc 2.1.0 (MIT OR Apache-2.0 OR LGPL-2.1-or-later), vex-sdk 0.27.1 (MIT), and wasip1 1.0.0 (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT). This is a conservative lockfile inventory, not evidence that all sixty packages are linked. Verify target-specific compiled dependencies, inspect in-source notices (particularly iced-x86), and preserve applicable full notice texts. Do not redistribute unrelated target-specific archives by default. Rust/std, SDK, Go and GTK notices, proprietary prerequisites, and complete corresponding source remain open. No executable changed.

## Compiled dependency follow-up

Maintainer reports 8.3 MiB private Cargo dependency collection and fingerprints for the console runtime including alloc, cfg_if, compiler_builtins, core, hashbrown, itoa, libc, memchr, panic_abort, panic_unwind, proc_macro, rustc_demangle, rustc_literal_escaper, rustc_std_workspace_alloc/core, serde_core, serde_json, std, std_detect, unwind and zmij, plus project crates. No AMPR crate fingerprints appeared in that find output; inspect the AMPR static library/build directories separately. A fingerprint is build evidence, not proof that every compiled object was included in the final linked executable. The iced-x86 crate archive contains README.md but no separately named license file. Retrieved and preserved the exact [upstream v1.22.0 MIT license](https://github.com/icedland/iced/blob/v1.22.0/LICENSE.txt) in licenses/ICED-X86-1.22.0-LICENSE.txt. Remaining target-specific exceptions are not assumed to be linked. Do not copy all lockfile packages blindly into public distribution.

## Unified private source audit bundle

The maintainer reported successful assembly of the approximately 63 MiB Monkey-Mount-v4.4-RC2-private-source-audit.tar.gz, including the exact review checkout source archive, six upstream source snapshots, locked registry collection, review notices, Rust library sources from the two local Docker images, and installed Go sources. SHA-256 verified locally: 02fc0678aadd0e1c4c497278e76103e257454ae60b9b084573df21d37687df2c. The actual archive has not yet been inspected by the reviewer. Do not label or distribute it as a complete corresponding-source release yet.

The Rust 1.99.0 and 1.100.0 top-level MIT, Apache and COPYRIGHT files were fetched from the upstream tags and have identical Git blob identities across these versions. Exact texts and Go 1.24.13 PATENTS have been retained in licenses/. The AMPR static library listings show Zstandard objects and compiler_builtins in both network variants. The Kraken README at v0.3.1 states GPL-3.0-or-later and displays docs/logo.png, but that is not an independent clearance of third-party artwork. The PlayGo 0.6 tag README still labels itself 0.5; use the pinned commit and verified binary manifest for identity, not that stale README version line.

Next: inspect actual audit archive contents and full notices, resolve the inherited Prospero build prerequisites/source correspondence and artwork questions, then prepare the final source and notice assets. Avoid unnecessary rebuilds; the tested console ELF remains unchanged. The draft and repository stay private.

## Independent inspection of the supplied private source audit

Received and inspected the 63 MiB archive with SHA-256 02fc0678aadd0e1c4c497278e76103e257454ae60b9b084573df21d37687df2c. Outer digest and all 199 internal manifest entries verified. The exact project source archive contains 448 regular files; its 435-entry source manifest also passed, as did the separate upstream and Cargo manifests. A targeted scan of the project source found no matches for GitHub PAT or private-key signatures or the maintainer's previously identified private path/address patterns. This is not a comprehensive secret/history scan.

Independent Git blob comparisons used the tested project commit a522a390ad31b2e543a9a770e461517b55eb079c and official upstream commit trees (not truncated):
- Kraken v0.3.1, 387e665f6372e1a11ae834c52e6f77ce99b2012b: 70 upstream files, 76 reviewed files; 51 identical, 14 modified, 11 added, five inherited SPRX files omitted from Git. The original documentation logo is unchanged.
- AMPR v0.5.1, e1789c11bf36c2f4e9b67c5452935c1816674a2c: 148 upstream files, 151 reviewed files; 142 identical, six modified, three added, zero removed.
- AMPR v0.5.2, ae5e1d1ec6834a4bdc8daf8f9990292f093db0fb: same counts and same nine changed/added paths as 0.5.1. The six modified paths are crates/ampr-format/src/lib.rs, crates/ampr-sys/src/rt/exports.rs, crates/ampr-sys/src/rt/mod.rs, crates/ampr-sys/src/rt/pack/window_aio.rs, crates/ampr-sys/src/rt/tune.rs and tools/generate_payload_exports.py. The added paths are crates/ampr-format/src/banana_wire.rs, crates/ampr-sys/src/rt/banana_network/conn.rs and crates/ampr-sys/src/rt/banana_network/mod.rs.

Magic-byte scans of the project and six upstream source archives found no ELF, FSELF, PE, ar, Mach-O or WASM signatures at the beginning of regular files. Four small project .bin files are format test fixtures. The Go and Rust library source archives do contain upstream test/target-specific binary fixtures and object archives; do not redistribute these indiscriminately. The installed Rust 1.99.0 std source contains the exact FreeBSD adaptation from the checked-in preparation script. Rust 1.100.0 core/alloc build source does not contain this modification. The full compiler-builtins and libm notices exist in both captured Rust source trees.

Artwork visual inspection: five source files, three unique images (Monkey icon and mascot, and inherited Kraken documentation logo). The Monkey icon and mascot are incorporated in the executable. The Kraken logo is unchanged from upstream v0.3.1 and used by its README, not identified as a compiled image. Confirm Monkey artwork provenance and upstream logo rights before public distribution. A GPL notice does not by itself establish third-party trademark clearance.

The supplied PlayGo and DLC project source files explicitly use Prospero SDK 2.000 and SDK headers/stub libraries. No proprietary SDK archive was found in the six upstream source snapshots. This does not resolve rights for any proprietary objects incorporated into the inherited released modules. Determine applicable system-library exceptions and any required permissions or corresponding source; do not assert that a public rebuild of those original binaries was demonstrated.

A separate local supplementary notice review ZIP was generated from the inspected archive: 158 entries, including 121 Cargo notice files, upstream licenses, Rust compiler-builtins/libm notices, Go standard-library vendor notices and exact Go/Rust/iced-x86 texts. SHA-256 753804722c5cfd49f677826488e58f41e199d0a8dfc3ecbf9897fbc53f6b2bec. The ZIP is a private review candidate, not a complete source or final notice package. All contained manifest entries checked successfully. No runtime source, existing release assets, repository visibility or main branch changed.

## Artwork retention and inherited SDK follow-up

Maintainer approved keeping the unchanged upstream Kraken logo in its original vendor documentation, not using it for Monkey branding. The tested checkout's vendor/kraken-runtime/README.md references docs/logo.png on line 1; the root README does not. No runtime change or logo replacement is requested. Preserve upstream attribution; no independent third-party trademark clearance is claimed. Monkey icon and mascot remain the branding; explicit artwork creation/rights provenance remains to be recorded if required.

The four inherited PlayGo/DLC SPRX files in the original RC2 development archive were independently rehashed and match the pinned published binary fingerprints. Each contains an ELF magic signature at byte offset 416. This is format evidence, not proof of full binary source correspondence or permission. The upstream MSBuild project files declare Prospero SDK 2.000 and weak import stub archives for kernel and libc; DLC additionally names an IPMI weak stub. These appear to be platform interface dependencies, but neither a stub name nor a GPL notice establishes the actual SDK redistribution terms. GPLv3 section 1 excludes qualifying system libraries and general-purpose tools from corresponding source; this does not grant rights to redistribute proprietary materials. See https://www.gnu.org/licenses/gpl-faq.html#SystemLibraryException and https://www.gnu.org/licenses/gpl-3.0.html. Seek upstream clarification if the exact redistribution status cannot be established from public terms. Do not redistribute an SDK archive or claim that a public independent build of those modules was proven. No runtime changes made.
