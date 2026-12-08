# Monkey Mount & Monkey Network
## Credits and acknowledgements
**Monkey Incorporate — independent homebrew research and development, 2026**

Development snapshot: Monkey Mount 4.4 SourceGuard RC2 / Monkey Network Server 1.2.0.

### Monkey Incorporate

The project originated from a virtual-drive-style concept for PS5 homebrew. Monkey Incorporate is responsible for the project direction, integration, Banana Drive interface and management extensions, Banana Network architecture, BananaPipe (BNP2) protocol, host server implementations, network integration, cache ownership safeguards, SourceGuard source-switching and source-specific compatibility settings, diagnostics and physical-console testing.

The local mounting and packed-content foundations are derived from existing open-source projects. We do not claim authorship of the upstream engines, codecs, system compatibility libraries or toolchains.

### Upstream developers

- **quer3q and Kraken Mount contributors** — [Kraken Mount 0.3.1](https://github.com/quer3q/kraken-mount): Rust runtime, package reader, discovery, caching, registration, launch and web-service foundations. Monkey Mount integrates and modifies this runtime.
- **quer3q and ampr-emu-ng contributors** — [ampr-emu-ng](https://github.com/quer3q/ampr-emu-ng): AMPR runtime, indexed content access and compressed-content support. Local versions 0.5.0 and 0.5.1 are retained; network versions 0.5.1 and 0.5.2 are modified derivatives.
- **drakmor and contributors** — [ampr_emu](https://github.com/drakmor/ampr_emu), the original C++ AMPR emulator from which ampr-emu-ng derives; [ShadowMountPlus](https://github.com/drakmor/ShadowMountPlus), the source of registration, overlay and backport concepts/code inherited through Kraken; [PlayGo Stub 0.6](https://github.com/drakmor/pgo_stub/tree/0.6) and [DLC Emulator 0.3](https://github.com/drakmor/dlc_emu/tree/0.3), the bundled upstream compatibility binaries.
- **boykopovar and AnyPS5 contributors** — [AnyPS5](https://github.com/boykopovar/AnyPS5), acknowledged by ampr-emu-ng for AMPR implementation and export research. This is inherited attribution, not a claim that Monkey directly bundles AnyPS5.
- **quer3q and PS5 Dump Forge contributors** — [PS5 Dump Forge](https://github.com/quer3q/ps5-dump-forge), packed-format ecosystem and build-recipe lineage. The complete Forge application is not part of this package.
- **phantomptr and PS5Upload contributors** — [PS5Upload](https://github.com/phantomptr/ps5upload), a workflow reference for manual application management. No direct bundled PS5Upload engine has been identified in the reviewed package.
- **Dima Dorfman** — BSD-2-Clause getpeereid compatibility implementation.
- **Klaus Klein and The NetBSD Foundation, Inc.** — BSD-2-Clause lockf compatibility implementation.
- **[PS5 Payload SDK](https://github.com/ps5-payload-dev/sdk), FreeBSD, Rust, LLVM, SQLite, Go, GTK and compression-library contributors** — platform and build foundations, runtime libraries and dependencies. See the accompanying license notices for specific versions and attribution.
- Thanks also to the wider homebrew community and contributors to the external tools used in testing. These acknowledgements do not imply endorsement or participation in Monkey development.

### AI-assisted development

AI-assisted software development tools were used during this project for code generation, implementation assistance, source analysis, debugging, test development and technical documentation. Project direction, design decisions, integration and physical hardware testing were led by Monkey Incorporate. AI assistance does not replace upstream attribution, license compliance, human review or hardware validation.

### Licensing and independence

Monkey-authored additions and the current host-server source are offered under GNU GPL-3.0-or-later as indicated by the project source and handoff documentation. Upstream components retain their applicable licenses and copyright notices. This credits document supplements, rather than replaces, the complete license texts, third-party notices and corresponding source.

This independent project is not affiliated with or endorsed by Sony Interactive Entertainment or the upstream developers. PlayStation and PS5 are trademarks of their respective owners. Use only software and content you are legally entitled to use. No warranty is offered to the extent permitted by law.
