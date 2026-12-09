# Monkey Mount v4.4 — SourceGuard RC2

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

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
- Banana Network: Dump Forge ZSTD-MAX22 (compression level 22), tested and recommended. Aim for equivalent or better compression efficiency with a compatible packed format; alternative profiles and network LZ4 launch are not validated. Higher compression ratios reduce the amount of data transferred over the network and can improve effective read throughput because decompression takes place on the console. Actual performance also depends on decompression speed, access patterns and network latency.
- FF/PFSC disk-image support (LVD): not included in this release.

These observations do not guarantee compatibility with every title or package.

The maintainer successfully built the source-review checkout and reported that the console ELF works as before on physical hardware (firmware 13.60). All four host targets built successfully; their complete runtime validation remains open. This is a release candidate, not universal compatibility certification.

Console build: 20261208T180912Z-947ac1666d4c.
Build checkout: a522a390ad31b2e543a9a770e461517b55eb079c.

## Private draft — not approved for distribution

The currently staged files are internal review candidates. Complete corresponding-source availability, dependency notices, artwork and distribution review must be resolved before public release. The source-review archive is not the final corresponding-source bundle. Do not publish this draft unchanged.

Use only legally authorized content on a trusted private network. Keep backups. Do not expose the network service to the internet.

See the repository documentation for credits, usage, build instructions and known limitations. Upstream projects retain their copyright and license terms. No affiliation or endorsement is implied.

## Community performance testing

Community testing with faster network connections is welcome, especially with a compatible 10GbE USB network adapter on the console connected to a 10GbE LAN. Adapter compatibility and actual throughput have not been verified. A 10 Gbit/s USB interface alone does not guarantee 10GbE performance. A related independent project worth testing is [tom-ps5-usbnet by wujiezero](https://store.brewology.com/ps5/tom-ps5-usbnet/), an experimental user-space driver for Realtek 2.5/5/10GbE USB Ethernet adapters. Banana Network uses standard TCP/IP sockets and has no fixed 1 Gbit/s link-speed cap in its connection code. Any faster network path accessible to both Monkey Mount and the AMPR streaming runtime may improve performance without link-speed-specific changes. The separate user-space lwIP stack may require integration; interoperability has not been tested.
