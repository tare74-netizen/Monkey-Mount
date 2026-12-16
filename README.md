<p align="center">
  <img src="MonkeyMount-v44-SOURCEGUARD-RC2/newui/monkey-mascot.webp" width="260" alt="Monkey Mount mascot holding a disc">
</p>

# Monkey Mount — PS5 Homebrew

**Monkey Incorporate · v4.4 RC8 · Current stable release (maintainer-selected)**

Monkey Mount is an independent homebrew content manager for PlayStation 5 (PS5). It provides a unified library for supported local and network-hosted content on a compatible homebrew-enabled console. It combines Banana Drive, Banana Network, SourceGuard and NativeGuard with existing open-source runtime foundations.

Manage supported content on internal storage, USB storage and a trusted private network from a unified library and browser-based interface.

## Downloads — v4.4 RC8

**Recommended PS5 release:** [Monkey Mount RC8 — PS5 ELF](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc8/monkey.mount.v4.4-rc8.elf)

[RC8 release and checksum](https://github.com/tare74-netizen/Monkey-Mount/releases/tag/v4.4-rc8) · [Tagged RC8 source](https://github.com/tare74-netizen/Monkey-Mount/tree/v4.4-rc8)

RC8 is the maintainer-selected stable release for tested configurations. It fixes USB/LAN ZSTD local-replica metadata comparison and aligns the JavaScript comparator with Rust. Compatibility is not guaranteed for every title, device, or firmware.

### Historical Monkey Network Server 1.2.0 downloads (RC3.1)

The server is required only for Banana Network / BananaPipe. Local Banana Drive use does not require the server. These archived downloads belong to RC3.1; use the compatible server version for your RC8 setup.

- [Windows x64 — desktop application](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc3.1/Monkey-Network-Server-v1.2.0-Windows-x64.zip)
- [Linux x64 — headless server](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc3.1/Monkey-Network-Server-v1.2.0-Linux-x64.tar.gz)
- [Linux x64 — GTK3 desktop application](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc3.1/Monkey-Network-Server-v1.2.0-Linux-Desktop-x64.tar.gz)
- [Linux ARM64 — headless server](https://github.com/tare74-netizen/Monkey-Mount/releases/download/v4.4-rc3.1/Monkey-Network-Server-v1.2.0-Linux-ARM64.tar.gz)

[**All RC3.1 release files, source code, licenses and checksums**](https://github.com/tare74-netizen/Monkey-Mount/releases/tag/v4.4-rc3.1) · [Server documentation](docs/SERVER.md)

## Tested environment and compatibility

The maintainer's previously documented test environment for **Monkey Mount v4.4 RC3.1** on PS5 firmware 13.60 consists of **Relapse, ELF Loader and KSLite 1.15 DR Test 3 Stable**.

- **KSLite 1.15 DR Test 3 Stable** is recommended when native A53 / Dev Install support is needed and has provided the best results in the maintainer's tests.
- **KSLite 1.11** has also been tested for ordinary Monkey Mount use when native installation through the Dev menu is not needed.
- Native installation is optional; a compatible KSLite runtime is still required.

**Recommendation:** Users are advised to stick with a compatible version that has already worked reliably in their own setup, rather than changing a working configuration unnecessarily. Other versions and firmware combinations have not been verified.

## Browser-based management

Monkey Mount can be managed directly on the PS5. As an additional option, the same management interface can also be accessed from a computer on the same trusted private LAN at `http://CONSOLE_LAN_IP:18765/` (replace `CONSOLE_LAN_IP` with the console's actual local IP address). No separate PC management application is required. This is the console-hosted interface, distinct from the Monkey Network Server's optional host-local dashboard. Never expose the management service to the public internet.

## Credits and acknowledgements

Monkey Mount is an independently developed project by Monkey Incorporate, built upon existing open-source technologies and research. Its aim is to explore new ideas, combine existing technologies and extend their capabilities. The developers and projects listed below are acknowledged solely as upstream sources of software, research or inspiration; they are not members of the Monkey Mount project or Monkey Incorporate, and their inclusion does not imply collaboration, participation, affiliation or endorsement. Special thanks to:

- **[quer3q](https://github.com/quer3q) and contributors** — [Kraken Mount](https://github.com/quer3q/kraken-mount) and [ampr-emu-ng](https://github.com/quer3q/ampr-emu-ng), whose runtime foundations are integrated and modified here; [PS5 Dump Forge](https://github.com/quer3q/ps5-dump-forge) for the packed-format ecosystem and build-recipe lineage.
- **[drakmor](https://github.com/drakmor) and contributors** — AMPR emulator, ShadowMountPlus, PlayGo Stub and DLC Emulator; upstream research, inherited foundations and compatibility components.
- **[boykopovar](https://github.com/boykopovar) and AnyPS5 contributors** — upstream AMPR and export research.
- **[phantomptr](https://github.com/phantomptr) and PS5Upload contributors** — workflow inspiration.
- **[PS5 Payload SDK](https://github.com/ps5-payload-dev/sdk), FreeBSD, NetBSD, Rust, LLVM, SQLite, Go, GTK and compression-library contributors** — platform, toolchain and library foundations.

**Monkey Incorporate's contributions** include project direction, BananaPipe (BNP2), Banana Network architecture, host server applications, Banana Drive management extensions and interface, SourceGuard, cache ownership safeguards, diagnostics, integration and physical hardware testing. Development is AI-assisted.

Existing upstream engines, codecs and compatibility libraries are not claimed as original Monkey work. All respective copyright and license terms remain applicable. See the [complete credits and licensing record](docs/CREDITS.md) for precise component attribution, including inherited research and individual compatibility-code authors. Acknowledgements do not imply endorsement.

## Supported platforms

- **Console:** PS5 with a compatible homebrew environment and ELF loader. Tested on firmware 13.60; other firmware versions are not certified by this release.
- **Host:** A compatible Monkey Network Server for network content; RC3.1 server downloads remain available as historical artifacts.
- **Connectivity:** Local storage, USB storage and a trusted private LAN. Network-hosted content requires the host server; local storage does not.

> **Compatibility:** RC8 is the selected stable 4.4 release; only tested configurations are supported.

## Release status

The default branch follows the existing RC8 release tag, with this updated landing page. The RC8 source snapshot is under [rc6/](rc6/) (the historical directory name is retained). The published RC8 ELF and its tag have not been rebuilt or renamed. RC9 remains available as a separate release, not the recommended stable version.

Monkey Mount 5, including the independent Rust Monkey Engine, is the next major development line and is not included in this stable snapshot.

RC3.1 was published on 2026-12-09 as a public pre-release. RC2 and RC3.1 are retained as historical candidates. See the [RC3.1 candidate review record](docs/RC3.1-REVIEW.md) for earlier build and validation details.

## Features

| Component | Purpose |
| --- | --- |
| Web management | Console-hosted management interface, also accessible from a computer on the same trusted private LAN. |
| Banana Drive | Manages supported package containers, extracted directories and ZSTD/LZ4-packed content on internal and USB storage. |
| Banana Network | Provides on-demand access to prepared ZSTD content hosted on a trusted local network. |
| BananaPipe (BNP2) | Custom read-only host-content protocol and corresponding server implementation. |
| SourceGuard | Identifies storage sources, tracks Home registration ownership and provides guarded source switching. |
| NativeGuard | Protects native installations by pausing applicable runtime activity when a native title is active. |
| Storage Inspector | Read-only inspection of storage and potentially unregistered content. |

SourceGuard keeps source-specific compatibility profiles and distinguishes verified registrations from unknown or protected installations. The project is designed to preserve original content and saved data; experimental system operations still require backups and careful testing.

## Development and validation

The maintainer selected RC3.1 after reporting successful RC3 operation and approving the compact RC3.1 interface on physical hardware. RC3.1 groups matching verified title IDs into one library entry, displays the verified active source, retains source-specific settings and presents compact controls and network status. This is a maintainer report, not a complete regression certification.

**Compatibility scope:**

- PS5 titles and homebrew: tested.
- PS4 titles and homebrew: not tested.
- Local formats tested during development: compatible PKG/FPKG packages, plain extracted folders and Zstandard (ZSTD)-packed folders.
- LZ4-packed folders: supported by the local runtime; full RC3.1 compatibility has not been established.
- Banana Network: Dump Forge ZSTD-MAX22 (compression level 22), tested and recommended. Aim for equivalent or better compression efficiency with a compatible packed format; alternative profiles and network LZ4 launch are not validated. Higher compression ratios reduce the amount of data transferred over the network and can improve effective read throughput because decompression takes place on the console. Actual performance also depends on decompression speed, access patterns and network latency.
- FF/PFSC disk-image support (LVD): not included in this release.

These observations do not guarantee compatibility with every title or package.

For historical context only, the earlier RC2 release candidate was **4.4-sourceguard-rc2**. A successful console-target build was recorded with build identifier `20261208T154757Z-30a232350440`. The developer subsequently reported good gameplay on physical hardware running firmware 13.60, with no observed gameplay-impacting issues during the sessions tested. This is a user observation, not comprehensive compatibility certification.

A subsequent clean review checkout build completed with identifier `20261208T180912Z-947ac1666d4c` after verified retrieval of all six inherited inputs. The maintainer subsequently reported that this newly built ELF works as before on the physical console. Comprehensive regression testing remains open.

Earlier development builds demonstrated smooth ZSTD streaming on a standard gigabit LAN in successful sessions, with potentially longer initial loading. Faster networks are an area for future validation.

Community testing with faster network connections is welcome, especially with a compatible 10GbE USB network adapter on the console connected to a 10GbE LAN. Adapter compatibility and actual throughput have not been verified. A 10 Gbit/s USB interface alone does not guarantee 10GbE performance.

A related independent project worth testing is [tom-ps5-usbnet by wujiezero](https://store.brewology.com/ps5/tom-ps5-usbnet/), an experimental user-space driver for Realtek 2.5/5/10GbE USB Ethernet adapters. Banana Network uses standard TCP/IP sockets and has no fixed 1 Gbit/s link-speed cap in its connection code.

Any faster network path accessible to both Monkey Mount and the AMPR streaming runtime may improve performance without link-speed-specific changes. The separate user-space lwIP stack may require integration; interoperability has not been tested.

I do not currently have access to suitable high-speed USB Ethernet hardware to test this setup myself. Community testing and feedback are welcome.

## Documentation

- [Installation and usage](docs/USAGE.md)
- [Build instructions and existing build scripts](docs/BUILD.md)
- [Architecture and project history](docs/ARCHITECTURE.md)
- [Credits and licensing](docs/CREDITS.md)
- [Release notes and known limitations](docs/RELEASE-NOTES.md)
- [Network server instructions](docs/SERVER.md)

## Safety and independence

Use only software and content you are legally entitled to use. Back up important data before testing. The experimental management service and network protocol are intended for trusted private networks and must not be exposed to the public internet.

Monkey Mount is independent and is not affiliated with or endorsed by platform manufacturers or upstream developers. Upstream projects retain their copyright and license terms. Monkey-authored additions are designated GPL-3.0-or-later. See the credits and licensing documentation for component-specific terms.

Development includes AI-assisted coding, debugging and documentation, with project direction, integration and physical hardware testing led by Monkey Incorporate.
