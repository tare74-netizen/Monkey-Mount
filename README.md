# Monkey Mount — PS5 Homebrew

**Monkey Incorporate · v4.4 RC2 · Release candidate**

Monkey Mount is an independent homebrew content manager for PlayStation 5 (PS5). It provides a unified library for supported local and network-hosted content on a compatible homebrew-enabled console. It combines Banana Drive, Banana Network, SourceGuard and NativeGuard with existing open-source runtime foundations.

## Supported platforms

- **Console:** PS5 with a compatible homebrew environment and ELF loader. Tested on firmware 13.60; other firmware versions are not certified by this release.
- **Host:** Monkey Network Server 1.2.0 for Windows x64, Linux x64 and Linux ARM64, with an optional Linux x64 GTK3 desktop application.
- **Connectivity:** Local storage, USB storage and a trusted private LAN. Network-hosted content requires the host server; local storage does not.

> **Private release preparation:** This repository is being assembled for public review. Source and binary distribution are not yet approved. The current build is a release candidate, not a stable release.

## Features

| Component | Purpose |
| --- | --- |
| Banana Drive | Manages supported package containers, extracted directories and ZSTD/LZ4-packed content on internal and USB storage. |
| Banana Network | Provides on-demand access to prepared ZSTD content hosted on a trusted local network. |
| BananaPipe (BNP2) | Custom read-only host-content protocol and corresponding server implementation. |
| SourceGuard | Identifies storage sources, tracks Home registration ownership and provides guarded source switching. |
| NativeGuard | Protects native installations by pausing applicable runtime activity when a native title is active. |
| Storage Inspector | Read-only inspection of storage and potentially unregistered content. |

SourceGuard keeps source-specific compatibility profiles and distinguishes verified registrations from unknown or protected installations. The project is designed to preserve original content and saved data; experimental system operations still require backups and careful testing.

## Development and validation

**Compatibility scope:**

- PS5 titles and homebrew: tested.
- PS4 titles and homebrew: not tested.
- Local formats tested during development: compatible PKG/FPKG packages, plain extracted folders and Zstandard (ZSTD)-packed folders.
- LZ4-packed folders: supported by the local runtime; full RC2 compatibility is not established.
- Banana Network: Dump Forge ZSTD-MAX22 (compression level 22), tested and recommended. Aim for equivalent or better compression efficiency with a compatible packed format; alternative profiles and network LZ4 launch are not validated. Higher compression ratios reduce the amount of data transferred over the network and can improve effective read throughput because decompression takes place on the console. Actual performance also depends on decompression speed, access patterns and network latency.
- FF/PFSC disk-image support (LVD): not included in this release.

These observations do not guarantee compatibility with every title or package.

The current release candidate is **4.4-sourceguard-rc2**. A successful console-target build was recorded with build identifier `20261208T154757Z-30a232350440`. The developer subsequently reported good gameplay on physical hardware running firmware 13.60, with no observed gameplay-impacting issues during the sessions tested. This is a user observation, not comprehensive compatibility certification.

A subsequent clean review checkout build completed with identifier `20261208T180912Z-947ac1666d4c` after verified retrieval of all six inherited inputs. The maintainer subsequently reported that this newly built ELF works as before on the physical console. Comprehensive regression testing remains open.

Earlier development builds demonstrated smooth ZSTD streaming on a standard gigabit LAN in successful sessions, with potentially longer initial loading. Faster networks are an area for future validation.

Community testing with faster network connections is welcome, especially with a compatible 10GbE USB network adapter on the console connected to a 10GbE LAN. Adapter compatibility and actual throughput have not been verified. A 10 Gbit/s USB interface alone does not guarantee 10GbE performance. A related independent project worth testing is [tom-ps5-usbnet by wujiezero](https://store.brewology.com/ps5/tom-ps5-usbnet/), an experimental user-space driver for Realtek 2.5/5/10GbE USB Ethernet adapters. Banana Network uses standard TCP/IP sockets and has no fixed 1 Gbit/s link-speed cap in its connection code. Any faster network path accessible to both Monkey Mount and the AMPR streaming runtime may improve performance without link-speed-specific changes. The separate user-space lwIP stack may require integration; interoperability has not been tested. I do not currently have access to suitable high-speed USB Ethernet hardware to test this setup myself. Community testing and feedback are welcome.

## Documentation

- [Installation and usage](docs/USAGE.md)
- [Build instructions](docs/BUILD.md)
- [Architecture and project history](docs/ARCHITECTURE.md)
- [Credits and licensing](docs/CREDITS.md)
- [Release notes and known limitations](docs/RELEASE-NOTES.md)
- [Private download preparation](docs/DOWNLOAD-PREPARATION.md)
- [Release checklist](docs/RELEASE-GATES.md)
- [Network server instructions](docs/SERVER.md)

Documentation is being assembled alongside the source and distribution review. The executable download candidates are currently staged in a private release draft; public downloads are not yet approved.

## Safety and independence

Use only software and content you are legally entitled to use. Back up important data before testing. The experimental management service and network protocol are intended for trusted private networks and must not be exposed to the public internet.

Monkey Mount is independent and is not affiliated with or endorsed by platform manufacturers or upstream developers. Upstream projects retain their copyright and license terms. Monkey-authored additions are designated GPL-3.0-or-later; component-specific notices and corresponding source obligations must be verified before distribution.

Development includes AI-assisted coding, debugging and documentation, with project direction, integration and physical hardware testing led by Monkey Incorporate.
