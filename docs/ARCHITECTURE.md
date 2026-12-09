# Architecture and development history

Monkey Incorporate began with a virtual-drive concept: allow a homebrew environment to work with multiple storage sources without needlessly duplicating large content files. Experiments with virtual block devices, USB, userspace filesystems and HTTP access informed the eventual network design. A virtual USB mass-storage implementation was not established as a working production path.

The project integrates the open-source Kraken Mount runtime and AMPR foundations instead of claiming a new package reader or compression algorithm. Monkey's contributions include integration, management UI, cache-ownership safeguards, SourceGuard, the Banana Network architecture, BananaPipe protocol and host server applications.

## Data path

```mermaid
flowchart LR
  A[Local SSD or USB] --> B[Banana Drive]
  C[Prepared host library] --> D[Monkey Network Server]
  D -->|BNP2 read-only TCP| E[Banana Network]
  B --> F[SourceGuard and Home management]
  E --> F
  B --> G[Local runtime and cache]
  E --> G
  G --> H[Supported content access]
```

Banana Drive supports the existing local runtime's compatible package and folder formats. Banana Network keeps large ZSTD archives on the host; the console prepares metadata, startup files, indexes and compatibility runtime/cache as required. Compressed reads are requested on demand over BNP2 and decompressed on the console. The Go server is a host application, not a console mount engine. The Python server is a reference implementation.

## SourceGuard

The management layer coordinates ownership evidence, source-specific profiles, user-selected sources and explicit switching. Local profiles use title ID plus path; network profiles use endpoint and path. Local generated caches remain title-keyed and may need rebuilding on source changes. The current network candidate list is scoped to the most recent browse.

The guarded switch prepares and checks a network destination before removing the old registration. Local preparation may be queued. Verification is separate from queue submission. Automatic rollback to a previous local source is limited to situations where removal is confirmed, no new registration or mount remains and the old source is available. Partial changes and previous network ownership require review. No automatic deletion of unknown physical content is introduced.

NativeGuard is the existing protection layer for native installations. Storage Inspector is observational only.

## Development milestones

- Initial virtual-drive prototype and local content management.
- Kraken-based integration and local package/folder compatibility, including supported packed formats.
- NativeGuard protection and improvements to cache ownership.
- Banana Network and BNP2; separate host application and isolated network AMPR variants.
- 4.4 SourceGuard RC1: source selection, persistent profiles and guarded ownership switching.
- 4.4 SourceGuard RC2: UI polling stability, shared Home presentation, readable settings, version/build metadata and pause reason reporting.

- 4.4 SourceGuard RC3.1: selected compact interface candidate, unified library presentation and retained per-source settings; host server version remains 1.2.0. Public pre-release published 2026-12-09.

## Performance observations

Earlier development sessions on standard 1 Gbit/s Ethernet reported smooth streaming after initial loading for tested content. Initial loading could be longer than a local installation. No universal frame-time, bandwidth or compatibility claim is made. The RC2 developer subsequently reported good gameplay without observed gameplay-impacting issues during the sessions tested.

Higher-bandwidth and lower-latency LANs are possible future improvements, not measured guarantees. High-speed USB Ethernet adapters and the tom-ps5-usbnet project are interesting future research directions; no compatibility or measured speed is claimed. BNP2 remains a read-only TCP protocol intended for a trusted LAN.

## Development process

The project uses iterative hardware tests, source analysis and AI-assisted development, including code, debugging, test development and documentation. Project direction and physical-console testing are led by Monkey Incorporate. This does not replace upstream credit, license compliance or independent review.
