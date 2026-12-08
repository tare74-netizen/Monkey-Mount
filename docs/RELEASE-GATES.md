# Private release checklist

This is a release-preparation repository. Keep it private until the distribution checks have been completed.

- [x] RC2 development archive available.
- [x] Developer console-target build completed.
- [x] Developer reported good gameplay in tested sessions.
- [x] Import the private reviewed source tree and verify its manifest; retrieve all six pinned build inputs. Complete notice audit remains open below.
- [ ] Verify the original Kraken baseline diff and current component provenance.
- [ ] Verify complete corresponding source for each redistributed GPL binary, including local AMPR 0.5.0/0.5.1, PlayGo Stub 0.6 and DLC Emulator 0.3. Record exact revisions, modifications, and build scripts.
- [ ] Verify exact dependency licenses and notice texts, including SDK, Rust/Cargo dependencies, Go runtime and applicable GTK/system library distribution.
- [ ] Inspect the final ELF, both network SPRX variants and host binaries for source correspondence and any proprietary objects or material that must not be distributed.
- [ ] Remove historical logs, personal paths/IPs, credentials, obsolete deployment helpers, unnecessary historical files and commercial content examples from the public export, without removing mandatory upstream notices.
- [x] Regenerate and verify the source manifest; maintainer reports successful clean export build.
- [x] Initial hardware check of the GitHub-built ELF: maintainer reports it works as before.
- [ ] Complete additional hardware regression checks and host runtime tests.
- [ ] Record additional hardware checks and known limits (source-switch failure, rollback, native removal, rest mode).
- [x] Stage private download candidates including all five executable targets; maintainer reports all eight SHA-256 checks passed.
- [ ] Record exact artifact hashes and source revision, inspect staged packages, finalize release notes and complete corresponding-source archive and notices. See [download plan](DOWNLOAD-PREPARATION.md).
- [ ] Only after review, change visibility and create the v4.4-rc2 pre-release. Do not claim stable or universal compatibility.

Reference: [GNU GPL v3](https://www.gnu.org/licenses/gpl-3.0.html), particularly sections 5–6. This checklist is not a legal certification. The full GPL text and upstream notices must accompany the actual source/binary distribution.
