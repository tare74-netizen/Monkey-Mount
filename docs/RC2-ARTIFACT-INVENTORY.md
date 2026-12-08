# RC2 private artifact inventory — 2026-12-08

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
