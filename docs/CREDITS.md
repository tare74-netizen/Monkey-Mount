# Credits and licensing

**Monkey Incorporate — independent homebrew research and development, 2026**

Monkey Mount 4.4 SourceGuard RC3.1 / Monkey Network Server 1.2.0.

Monkey Incorporate is responsible for project direction, integration, Banana Drive management extensions and interface, Banana Network architecture, BananaPipe (BNP2), host applications, network integration, cache ownership safeguards, SourceGuard, diagnostics and hardware testing. Existing upstream engines, codecs and compatibility libraries are not claimed as original Monkey work.

## Upstream acknowledgements

- **quer3q and Kraken Mount contributors** — [Kraken Mount](https://github.com/quer3q/kraken-mount) 0.3.1, the package reader, discovery, caching, registration, launch and web-service foundations. Monkey integrates and modifies this runtime.
- **quer3q and ampr-emu-ng contributors** — [ampr-emu-ng](https://github.com/quer3q/ampr-emu-ng), indexed and compressed-content access. Local versions 0.5.0 and 0.5.1 are retained; network 0.5.1 and 0.5.2 are modified derivatives.
- **drakmor and contributors** — [ampr_emu](https://github.com/drakmor/ampr_emu), original C++ AMPR emulator; [ShadowMountPlus](https://github.com/drakmor/ShadowMountPlus), registration/overlay/backport lineage inherited through Kraken; [PlayGo Stub](https://github.com/drakmor/pgo_stub/tree/0.6) 0.6 and [DLC Emulator](https://github.com/drakmor/dlc_emu/tree/0.3) 0.3, bundled upstream compatibility components.
- **boykopovar and AnyPS5 contributors** — [AnyPS5](https://github.com/boykopovar/AnyPS5), acknowledged upstream for AMPR and export research; inherited credit, not a claim of direct bundling.
- **quer3q and PS5 Dump Forge contributors** — [PS5 Dump Forge](https://github.com/quer3q/ps5-dump-forge), packed-format ecosystem and build-recipe lineage; the complete Forge application is not included.
- **phantomptr and PS5Upload contributors** — [PS5Upload](https://github.com/phantomptr/ps5upload), workflow reference; no direct bundled engine was identified in the reviewed package.
- **Dima Dorfman** — BSD-2-Clause getpeereid compatibility implementation.
- **Klaus Klein and The NetBSD Foundation, Inc.** — BSD-2-Clause lockf compatibility implementation.
- **[PS5 Payload SDK](https://github.com/ps5-payload-dev/sdk), FreeBSD, Rust, LLVM, SQLite, Go, GTK and compression-library contributors** — platform and build foundations, runtime libraries and dependencies. Applicable versions and copyright notices belong in the corresponding distribution.

Thanks to the wider homebrew community. The listed upstream developers and projects are acknowledged solely as sources of software, research or inspiration; they are not members of Monkey Mount or Monkey Incorporate. These acknowledgements do not imply collaboration, participation, affiliation or endorsement.

## AI-assisted development

AI-assisted tools were used for implementation assistance, code generation, source analysis, debugging, testing and documentation. Project direction, design decisions, integration and physical hardware testing were led by Monkey Incorporate.

## License status and distribution

Monkey-authored additions and the host server are designated GNU GPL-3.0-or-later. Kraken and AMPR retain their upstream GPL notices; the inherited PlayGo and DLC components are identified by their upstream GPL notices. Other dependencies retain their own licenses. Preserve all original copyright and license texts. This credits page supplements, not replaces, those texts and complete corresponding source.

**License review record (2026-12-09):** the maintainer's preceding review identified Monkey Mount, Kraken, AMPR, PlayGo Stub and DLC Emulator as GPL-family components (recorded as GPLv3-or-later in that review), and identified GPL/BSD file-specific terms in the PS5 Payload SDK. Rust and Go license texts were collected, upstream credits were retained, and modified component sources were recorded as retained. The public RC3.1 release includes license and notice files. This records the completed license-identification review; it does not independently establish complete corresponding source for every distributed binary, all SDK-derived distribution rights, exact third-party notice coverage or final binary inspection. See [release gates](RELEASE-GATES.md).

Monkey Mount is independent and is not affiliated with or endorsed by Sony Interactive Entertainment or the upstream developers. PlayStation and PS5 are trademarks of their respective owners. Use only software and content you are legally entitled to use.
