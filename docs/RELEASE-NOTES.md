# Monkey Mount v4.4 — RC3.1 candidate

**Tag: v4.4-rc3.1 | Published pre-release candidate | 2026-12-09 local time**

RC3.1 is the selected candidate. Matching verified title IDs are grouped into a unified library entry, source-specific settings remain separate, and the interface and network status are more compact. Monkey Network Server remains version 1.2.0. The maintainer reported successful RC3 operation and approved the RC3.1 interface on physical hardware. The exact RC3.1 build and 19 published assets are documented in [RC3.1 candidate review](RC3.1-REVIEW.md). Publication was confirmed on 2026-12-09. This is not a full regression certification or legal certification.


**Browser-based management:** Open the Monkey Mount management interface from a computer on the same trusted private LAN at `http://CONSOLE_LAN_IP:18765/` (replace `CONSOLE_LAN_IP` with the console's actual local IP address). No separate PC management application is required. This is the console-hosted interface, distinct from the Monkey Network Server's optional host-local dashboard. Never expose the management service to the public internet.

For current usage, see [RC3.1 usage](USAGE.md). The historical RC2 records below are retained for provenance; they do not identify the currently published console binary.

---

## Historical RC2 release notes

**Proposed tag: v4.4-rc2 | Pre-release | 2026-12-08**

PS5 homebrew content manager with an optional Windows/Linux network host. Tested on console firmware 13.60 with a compatible homebrew environment and ELF loader.

Historical RC2 release preparation record. RC2 was staged as a draft.

## Changes

- Prevents unnecessary SourceGuard panel clearing and DOM replacement during polling; suppresses overlapping requests and stale responses.
- Adds visible shared Home management in Banana Network, with selection and entry points from catalog and installed lists.
- Presents saved and prepared compatibility profiles as readable text. Raw technical data is separated from the normal view.
- Unifies runtime version display and build identification.
- Exposes read-only pause reason information.
- Retains RC1 guarded switching, source-specific profiles, existing PlayGo policy, read-only storage inspection and ownership safeguards.
- No changes to the underlying Banana Drive/Network engines, BNP2, AMPR runtime source, NativeGuard or Server 1.2.0 in this hotfix.

## Evidence

- Developer build completed successfully: 4.4-sourceguard-rc2, build 20261208T154757Z-30a232350440.
- Maintainer reported successful verified upstream input retrieval and clean review build: 20261208T180912Z-947ac1666d4c. On 2026-12-08 the maintainer reported that the new ELF works as before on the physical console. Comprehensive regression testing and artifact inspection remain pending. See [download preparation](DOWNLOAD-PREPARATION.md).
- Developer reported good gameplay on physical hardware with no observed gameplay-impacting issues in tested sessions. The report does not certify every title or management operation.
- Archived host checks: 102 tests, 96 passed, 2 failed, 4 skipped. Six new RC2 checks passed. The two failures also occurred in RC1 (historical exact-source assertions for v37/v38).
- JavaScript syntax, simulated polling behavior, protected-core comparisons and package integrity checks are recorded in the RC2 test report. These do not replace physical browser tests.

## Known limitations

**Compatibility scope:**

- PS5 titles and homebrew: tested.
- PS4 titles and homebrew: not tested.
- Local formats tested during development: compatible PKG/FPKG packages, plain extracted folders and Zstandard (ZSTD)-packed folders.
- LZ4-packed folders: supported by the local runtime; full RC2 compatibility is not established.
- Banana Network: Dump Forge ZSTD-MAX22 (compression level 22), tested and recommended. Aim for equivalent or better compression efficiency with a compatible packed format; alternative profiles and network LZ4 launch are not validated. Higher compression ratios reduce the amount of data transferred over the network and can improve effective read throughput because decompression takes place on the console. Actual performance also depends on decompression speed, access patterns and network latency.
- FF/PFSC disk-image support (LVD): not included in this release.

These observations do not guarantee compatibility with every title or package.

Native A53/Dev Install removal, exact freed storage, comprehensive rest-mode recovery, interruption/rollback and all source-switch combinations require further hardware validation. SourceGuard's network view is not a permanent offline-host inventory. Source identity is path-based locally; the local cache remains title-keyed. Home icon graphics are unchanged. Prepared settings are not runtime module introspection.

Server Windows desktop runtime validation remains pending; Linux x64 GTK was exercised under Xvfb in the earlier server handoff. ARM64 is headless in the distributed development build. Network LZ4 launch is not validated. No automatic discovery or encrypted WAN transport is offered.

Report issues with minimal reproduction steps, version/build ID, firmware, source format, compatibility settings and sanitized diagnostics. Do not attach commercial content, credentials, personal logs or saved data.

## Community performance testing

Community testing with faster network connections is welcome, especially with a compatible 10GbE USB network adapter on the console connected to a 10GbE LAN. Adapter compatibility and actual throughput have not been verified. A 10 Gbit/s USB interface alone does not guarantee 10GbE performance. A related independent project worth testing is [tom-ps5-usbnet by wujiezero](https://store.brewology.com/ps5/tom-ps5-usbnet/), an experimental user-space driver for Realtek 2.5/5/10GbE USB Ethernet adapters. Banana Network uses standard TCP/IP sockets and has no fixed 1 Gbit/s link-speed cap in its connection code. Any faster network path accessible to both Monkey Mount and the AMPR streaming runtime may improve performance without link-speed-specific changes. The separate user-space lwIP stack may require integration; interoperability has not been tested.
