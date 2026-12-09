# Build instructions — v4.4 RC3.1

The existing build scripts are included in the exact RC3.1 source-review snapshot. The root `build-all.sh` wrapper predates RC3.1 and calls the host and console build scripts; the host and console entry points also exist separately. The maintainer reported a successful RC3.1 console build from commit `577d8897221cfc59457e96cba309e8004dcbd8ec` (build ID `20261208T222138Z-d5f1df07dedd`). A new independent end-to-end clean-environment run of the combined wrapper has not been verified. The procedures below retain the original RC2 layout and validation history; the source directory name still contains RC2. The source repository and RC3.1 pre-release are public. On 2026-12-09 the maintainer also verified a fresh main checkout at `60d59b31f5eaa0c1615cb15168455ae099556731`: source hashes, host unit tests and all four host builds passed, with a clean tracked working tree. This host-only validation is distinct from the original release artifact build.

## Prepare the pinned upstream inputs

The original source review snapshot has been incorporated into the current source tree. Work from the repository root. Verify the source snapshot before fetching dependencies:

```sh
sha256sum -c --quiet SOURCE-SHA256SUMS
python3 scripts/prepare-upstream-inputs.py --fetch
python3 scripts/prepare-upstream-inputs.py
```

The helper checks the file size, SHA-256 and upstream Git blob identity for all six inherited local runtime inputs. It uses immutable Kraken and Dump Forge commit URLs, not latest releases. It refuses to overwrite different existing inputs. Downloaded files are local-only and must not be committed. The maintainer's original private ZIP is no longer required for this proposed preparation path.

The helper was exercised offline against the actual RC2 inputs: all six verified, the already-present input check passed, corrupt existing input was rejected without overwriting it, and a bad final download was rejected before writing any downloaded file. On 2026-12-08 the maintainer reported successful live HTTPS retrieval of all six inputs and a successful full build from the review checkout. Source availability and redistribution obligations remain release gates. This helper is not a substitute for corresponding source, nor a public release approval.

## Console target

Use Linux or WSL2 with Docker, Bash, Python 3 and standard command-line tools. Docker must be running; the first build needs internet access to obtain the pinned dependencies. Prefer a separate working directory and retain the previous release candidate. Do not use historical deployment helpers.

From the console source directory (the historical RC2 directory name is retained for RC3.1):

```sh
cat vendor/kraken-runtime/src/monkey_version.txt
sha256sum -c --quiet SHA256SUMS
python3 -m unittest discover -s tests -p 'test_v44*.py' -v
bash scripts/build_network_wsl.sh
```

Expected version for the selected RC3.1 source: `4.4-sourceguard-rc3.1`.

Expected output: `build/monkey mount v4.4-sourceguard-rc3.1.elf`.

The script verifies the source manifest, prepares the AMPR variants, checks UI consistency and builds the console runtime in Docker. It does not deploy to a host or console.

The developer successfully built RC2 using the supplied script (Rust 1.99.0; build ID 20261208T154757Z-30a232350440). The subsequent clean review build completed with build ID 20261208T180912Z-947ac1666d4c. Neither output ELF has been independently inspected yet; the maintainer subsequently reported that the new ELF works as before on physical hardware; comprehensive regression checks remain open. See [DOWNLOAD-PREPARATION.md](DOWNLOAD-PREPARATION.md).

```sh
sha256sum "build/monkey mount v4.4-sourceguard-rc3.1.elf"
```

Keep the hash with the exact source revision and build log. A build ID includes UTC build time and part of the source-manifest hash; reproducible bit-for-bit output has not been demonstrated.

## Host server

The server source uses Go 1.23 or compatible later tooling. The clean host build used Go 1.23.0 explicitly because Ubuntu's Go 1.22.2 automatic toolchain selection attempted to download the unavailable unqualified `go1.23` toolchain. This records the successful test, not a recommendation to use an outdated toolchain for future releases. The root build-servers.sh expects the directory Monkey-Network-Server-v1.2.0/source. From the combined distribution root:

```sh
bash build-servers.sh
# Optional Linux GTK3 desktop build (requires CGO and GTK3 development tools):
MONKEY_BUILD_GTK=1 bash build-servers.sh
```

The script runs go test and go vet, and builds Linux x64/ARM64 headless and Windows x64 desktop targets in build/server. The optional GTK build is Linux x64. The Windows-specific build-server.ps1 is also present in the development distribution. No Python or Go installation is required to run an already-built native server.

## Validation

- The archived host suite reports 96 passed, 2 failed and 4 skipped out of 102. Both failures also occurred in the unchanged RC1 baseline. The six new RC2 tests passed.
- A simulated DOM test is not a real console-browser test.
- Build both network AMPR variants and retain their verification logs.
- Test on a real device with disposable, legally authorized content. Confirm version, library and Home management on both pages, source-switch journal, original content and saved data preservation, network interruption, rest mode and native-install removal behavior.
- Do not distribute binaries until corresponding source and notices are complete and the exact binary has been inspected.

## Distribution layout

The development archive includes historical logs and old deployment helpers which must not be published wholesale. The final source export must keep all required source, build inputs, lockfiles, scripts and license notices, regenerate the manifest where needed, and be validated by rebuilding from the exported tree.
