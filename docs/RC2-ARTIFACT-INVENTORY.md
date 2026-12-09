# RC2 private artifact inventory — 2026-12-08

> **Historical RC2 record:** This document preserves the earlier review or staging state. The current public pre-release is RC3.1; see the [RC3.1 candidate review](RC3.1-REVIEW.md), [current release notes](RELEASE-NOTES.md) and [release checklist](RELEASE-GATES.md). Historical instructions and test results are not current publication status or RC3.1 certification.

Maintainer-reported checksums from successfully verified private download staging. These are not independently rehashed by the repository reviewer because the binary assets remain on the maintainer's machine. No public release is authorized by this record.

- Exact build checkout: `a522a390ad31b2e543a9a770e461517b55eb079c` (confirmed retrievable from GitHub).
- Console build ID: `20261208T180912Z-947ac1666d4c`.
- Console source manifest SHA-256: `947ac1666d4c83bd938762198524092a7fde199245115026a3637fdffbf55835`.
- Combined source manifest SHA-256: `b20aa87e7fba70e49537fff9a0c3f88d2870877fea04227b105927b7e48577de`.
- All four server binaries report Go 1.24.13, the same VCS revision, and vcs.modified=false. Windows and headless Linux builds report CGO_ENABLED=0; GTK desktop reports CGO_ENABLED=1. The target metadata matches Windows amd64, Linux amd64, Linux arm64 and Linux amd64 desktop.
- The maintainer reported that the console ELF works as before on physical hardware.

## Staged file SHA-256 values

```text
df4884ff5adcb39121bd5a0ed97f407d7c9dad542ac4c98585c100070d03c450  BUILD-PROVENANCE.txt
125baa44c1dae9dd251a52859718a061eb501e08e7b5070b63239438783c2d3c  Monkey-Mount-v4.4-RC2-PS5.zip
d69fb4fb8083c8e0df505cd8f4cafc473da6eb7dac35d2000af5509ac3991a9d  Monkey-Mount-v4.4-RC2-source-review.tar.gz
95a69edb8d1a5bc80eda32d803fb7dc422e907d4128724a3ac566166c5f44f6b  Monkey-Mount-v4.4-RC2.elf
32f795b4e792e68950e73a7410e5aa63227bc51e06c6149cd20f109ae5f744f4  Monkey-Network-Server-v1.2.0-Linux-ARM64.tar.gz
97c6c18998de9965dd3d451a5d49c83379234613f28a1f85d1408af80f18f2ce  Monkey-Network-Server-v1.2.0-Linux-Desktop-x64.tar.gz
13f490974c6063bce59052024e048a7a244ebe05be73c90d2dd47fd288649a2d  Monkey-Network-Server-v1.2.0-Linux-x64.tar.gz
77f2520f214580e10e6c44eeef3a0ed675bd5a8418710cd61e17db70b768f644  Monkey-Network-Server-v1.2.0-Windows-x64.zip
```

All eight checks passed in the maintainer's terminal. If any packages are regenerated (including updated documentation or notices), regenerate their checksums and retain the original ELF hash for comparison. The private source-review archive is not yet a complete corresponding-source distribution. Full license review, binary inspection and remaining host runtime tests are open.

## Revised private staging — 2026-12-08

The four host binaries were rebuilt with GOFLAGS=-trimpath; the maintainer reported zero matches for the tested private path prefixes and the same console ELF hash. The updated staging helper requires the exact Go 1.24.13 license blob and matching trimmed host provenance. The maintainer reported all eight updated checksum checks passed. The following supersede the initial archive hashes above for the revised private candidates.

```text
af331ce9178eea8a397bc7c59075bca76a0625461248fe08fb327ebffda12009  BUILD-PROVENANCE.txt
d6c465ba74d9b92352d5c8aef8c0e1fcf3d2caf175ecd2501d965e89f1e99d8c  Monkey-Mount-v4.4-RC2-PS5.zip
d69fb4fb8083c8e0df505cd8f4cafc473da6eb7dac35d2000af5509ac3991a9d  Monkey-Mount-v4.4-RC2-source-review.tar.gz
95a69edb8d1a5bc80eda32d803fb7dc422e907d4128724a3ac566166c5f44f6b  Monkey-Mount-v4.4-RC2.elf
3abcb558bec789b7e031a32cfece284215be599a6e4040ea66355324ca42d0f8  Monkey-Network-Server-v1.2.0-Linux-ARM64.tar.gz
7c469fd68c989b4c45c2846e0e49e1e02ed58588c9da659ee02fe57c34477f6b  Monkey-Network-Server-v1.2.0-Linux-Desktop-x64.tar.gz
9403da728d644563f298f7bafac6f4137cb85acb61c99b29d01ffa2317b23380  Monkey-Network-Server-v1.2.0-Linux-x64.tar.gz
95dcd7af3dca95b436a07a87327d592f2e128595a2228809767ec3f99d2ed7b1  Monkey-Network-Server-v1.2.0-Windows-x64.zip
```

These remain private candidate artifacts, not approved for distribution. The console ELF and exact checkout source archive hashes are unchanged; the other six hashes changed. The new packages have not been independently inspected by the reviewer.

## Private release upload verification

GitHub Releases API confirms draft=true, prerelease=true, target a522a390ad31b2e543a9a770e461517b55eb079c, and nine uploaded assets. All eight published-by-API asset SHA-256 values match the revised local inventory above. SHA256SUMS.txt itself has GitHub-reported SHA-256 3e4087c49525c79559b4afb886d9ab2480fdc0f55a52e1b7a038637eb12212c0. Draft upload is not publication approval. Remaining corresponding-source and dependency notice checks are open.
