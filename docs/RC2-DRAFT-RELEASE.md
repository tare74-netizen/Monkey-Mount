# Monkey Mount v4.4 — SourceGuard RC2

**Monkey Incorporate | Pre-release candidate**

Independent homebrew content manager for PlayStation 5 (PS5), integrating Banana Drive, Banana Network, SourceGuard and NativeGuard, with Monkey Network Server 1.2.0 for Windows and Linux hosts. Requires a compatible homebrew environment and ELF loader on the console. Tested on firmware 13.60; other firmware versions have not been certified.

## Downloads (private staging)

- PS5 ELF or ZIP with usage documentation.
- Monkey Network Server for Windows x64, Linux x64, Linux ARM64 and Linux x64 GTK3 Desktop.
- Build provenance and SHA-256 checksums.
- Exact build checkout source-review archive.

## Validation

**Compatibility scope:**

- PS5 titles and homebrew: tested.
- PS4 titles and homebrew: not tested.
- Local formats tested during development: compatible PKG/FPKG packages, plain extracted folders and Zstandard (ZSTD)-packed folders.
- LZ4-packed folders: supported by the local runtime; full RC2 compatibility is not established.
- Banana Network: Dump Forge ZSTD-MAX22 (Zstandard compression level 22) is the only network packing profile confirmed to work in the maintainer's tests and is the recommended profile. Other compression profiles and network LZ4 launch are not validated.
- FF/PFSC disk-image support (LVD): not included in this release.

These observations do not guarantee compatibility with every title or package.

The maintainer successfully built the source-review checkout and reported that the console ELF works as before on physical hardware (firmware 13.60). All four host targets built successfully; their complete runtime validation remains open. This is a release candidate, not universal compatibility certification.

Console build: 20261208T180912Z-947ac1666d4c.
Build checkout: a522a390ad31b2e543a9a770e461517b55eb079c.

## Private draft — not approved for distribution

The currently staged files are internal review candidates. Complete corresponding-source availability, dependency notices, artwork and distribution review must be resolved before public release. The source-review archive is not the final corresponding-source bundle. Do not publish this draft unchanged.

Use only legally authorized content on a trusted private network. Keep backups. Do not expose the network service to the internet.

See the repository documentation for credits, usage, build instructions and known limitations. Upstream projects retain their copyright and license terms. No affiliation or endorsement is implied.
