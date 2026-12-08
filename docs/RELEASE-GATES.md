# Release checklist

The source repository became public on 2026-12-09 local time. At the time of this update the RC3.1 binary release is still a draft. Open items below are retained as outstanding checks, not as completed work.

- [x] RC2 development archive available.
- [x] Developer console-target build completed.
- [x] Developer reported good gameplay in tested sessions.
- [x] Import the private reviewed source tree and verify its manifest; retrieve all six pinned build inputs. Complete notice audit remains open below.
- [x] Verify upstream Git blob comparison for Kraken 0.3.1 and both modified network AMPR versions 0.5.1/0.5.2. See RC2-DISTRIBUTION-AUDIT.md.
- [ ] Verify complete corresponding source for each redistributed GPL binary, including local AMPR 0.5.0/0.5.1, PlayGo Stub 0.6 and DLC Emulator 0.3. Record exact revisions, modifications, and build scripts.
- [ ] Verify exact dependency licenses and notice texts, including SDK, Rust/Cargo dependencies, Go runtime and applicable GTK/system library distribution.
- [ ] Inspect the final ELF, both network SPRX variants and host binaries for source correspondence and any proprietary objects or material that must not be distributed.
- [ ] Remove historical logs, personal paths/IPs, credentials, obsolete deployment helpers, unnecessary historical files and commercial content examples from the public export, without removing mandatory upstream notices.
- [x] Regenerate and verify the source manifest; maintainer reports successful clean export build.
- [x] Initial hardware check of the GitHub-built ELF: maintainer reports it works as before.
- [ ] Complete additional hardware regression checks and host runtime tests.
- [ ] Record additional hardware checks and known limits (source-switch failure, rollback, native removal, rest mode).
- [x] Stage private download candidates including all five executable targets; maintainer reports all eight SHA-256 checks passed.
- [x] Record exact build checkout and staged artifact hashes; verify eight GitHub asset digests against the local inventory. 
- [x] Independently verify the supplied private audit archive (199 internal hashes, 435-entry project source manifest) and preserve supplementary notices. 
- [ ] Resolve remaining corresponding-source and notice obligations, artwork and inherited SDK-built module distribution rights; inspect actual binary contents where necessary and finalize release assets. See [download plan](DOWNLOAD-PREPARATION.md).
- [x] RC3.1 exact build revision and maintainer-tested ELF digest recorded; 19 private release assets uploaded. GitHub reports matching ELF and unchanged host package digests.
- [x] Existing root build wrapper and separate build scripts present in RC3.1 source snapshot.
- [ ] Independently verify the full RC3.1 build workflow in a fresh environment; do not claim a successful combined-wrapper run without evidence.
- [x] Integrate the reviewed source and documentation into main (PR #2, merge b4afad4f2396d9ce0404b9791f7dcf11f1bc3633).
- [x] Main branch protection active: pull request with one approval, no force push or branch deletion, no bypass actors listed.
- [ ] Verify collaborator write access; the integration cannot read the full collaborator list.
- [x] Repository visibility changed to public by the maintainer.
- [ ] RC3.1 binary release publication remains unconfirmed. Do not claim stable or universal compatibility.

Reference: [GNU GPL v3](https://www.gnu.org/licenses/gpl-3.0.html), particularly sections 5–6. This checklist is not a legal certification. The full GPL text and upstream notices must accompany the actual source/binary distribution.
