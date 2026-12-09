# Installation and usage

**Monkey Mount 4.4 SourceGuard RC3.1 — release candidate**

This guide assumes an existing compatible homebrew environment and content you are legally entitled to use. Back up saved data and keep the previous working build. Never run two mount managers during the same console boot. The management service is intended only for a trusted private network.

## Requirements

- The development console runs firmware 13.60. Other firmware versions are not certified.
- The tested external environment uses Relapse, ELF Loader and KSLite 1.15 DR Test 3 Stable. Native A53/Dev Install support is external to Monkey Mount.
- Local storage is sufficient for Banana Drive. Banana Network additionally requires a compatible host server, a wired LAN recommended for testing, and free space for local preparation/cache.
- Use only your own legally authorized content. Do not copy system software, keys, commercial game assets or private logs into the repository.

## First launch

Start from a fresh console boot with your already working compatible environment. Load only the RC3.1 ELF with your existing loader. No automatic deployment or jailbreak host is provided by this project. Open the console-hosted management interface from a computer's web browser on the same trusted private LAN at `http://CONSOLE_LAN_IP:18765/`. Replace CONSOLE_LAN_IP with the actual address. Wait for the library scan. No separate PC management application is required. The console interface is distinct from the optional host-local server dashboard. Never expose either management interface to the public internet.

Check `/api/health` on that same service. Expect `monkey_version` to be `4.4-sourceguard-rc3.1`. The build ID identifies the particular build. Inspect `pause_reasons`, `engine_stopped` and `native_sleep` if processing is paused. Do not bypass an active safety guard. Refresh the browser if an older UI remains cached.

## Banana Drive

1. Configure the local library scan paths in the Banana Drive management interface. Use separate directories for original content and generated cache.
2. Scan after copying content completely. Supported package containers are processed by the existing runtime; ordinary extracted folders require an explicit Home mount.
3. Select a title in Game library and inspect the format, title ID, source path, Home owner and compatibility settings.
4. Save the settings and use the applicable Mount/Install to Home action. Wait for the operation to finish and check its result before launching.
5. For removal, use the appropriate Monkey-managed Home removal action. Do not use cache removal as a substitute for source removal, or remove native installations through Monkey.

Local support includes the project's existing supported PKG/FPKG containers, ordinary extracted folders and compatible ZSTD/LZ4-packed folders. Not every package is supported; an unsupported or encrypted container is not necessarily damaged. Do not assume that a normal package or patch can be read by the mount runtime.

## Banana Network

The host needs the entire prepared directory, not just a compressed archive. Preserve metadata, startup files, archive indexes and the directory structure. For Banana Network, use Dump Forge's ZSTD-MAX22 profile (Zstandard compression level 22), tested and recommended for maximum compression. Equivalent or better compression efficiency may also be suitable with a compatible packed format, but other profiles and network LZ4 launch have not been validated. Higher compression ratios reduce the amount of data transferred over the network and can improve effective read throughput because decompression takes place on the console. Actual performance also depends on decompression speed, access patterns and network latency.

### Windows desktop

After obtaining a reviewed server build, run MonkeyNetworkServer.exe. Add the library folder; the first root can use an empty alias and further roots need unique aliases. Set the bind IPv4 address to the host LAN address, allow only the console's LAN IP and use TCP port 18773 (or a deliberately chosen spare port). Save settings and Start. Restrict the firewall to that client and port. The executable is unsigned; Windows GUI runtime behavior still needs validation.

### Linux desktop and headless

A Linux x64 desktop build requires GTK3 and glibc >= 2.34. An ARM64 headless build is supported by the build scripts. Example CLI configuration (substitute real addresses and paths):

```sh
./monkey-network-linux-x64 --root /path/to/library \
  --bind HOST_LAN_IP --allow CONSOLE_LAN_IP --port 18773 --no-ui
```

With `--no-ui` the optional HTTP management service is disabled. Never run two servers on the same address/port or have them write the same configuration. Close running titles before changing the server or library configuration.

### Connect from Monkey Mount

1. Open Banana Network and enter the host address and BNP2 port.
2. Use Test Connection, then Browse/scan the library.
3. Select a compatible prepared title. Review the SourceGuard / Home management panel and its source-specific settings.
4. Use the existing network Home install action for a new registration, or the guarded source switch for an existing Monkey-owned registration.
5. Let preparation finish. Verify the registration before launch. The large archives stay on the host; required local files and runtime metadata are prepared on the console.

The server reads source files only. BNP2 has no transport encryption or cryptographic authentication; IP filtering is not an authentication substitute. Do not expose it to the internet. Prefer a trusted isolated LAN. Keep the host running throughout use.

## SourceGuard and compatibility

RC3.1 groups matching verified title IDs into one library entry while retaining individual sources and source-specific settings. The Home management panel is shared between Game library and Banana Network. A known title can have several local paths and network candidates. Only one verified active registration should be used at a time. Network candidates reflect the last successful browse, not a permanent inventory of offline hosts.

Close the running title before switching sources. Review the destination, version and profile. Use the explicit switch action only for a verified Monkey-owned registration. A native or uncertain owner is protected. A queued switch is not success: wait for verified status. If it reports needs_review or partial registration, stop and investigate. Do not delete unknown data to clear a conflict.

| Setting | Meaning |
| --- | --- |
| PlayGo Auto | Detects the executable's PlayGo dependency when deciding whether to prepare the compatibility stub. |
| PlayGo Fix / Force PlayGo | Reports content availability through the compatibility stub; can resolve some content availability errors or loading freezes. It cannot restore absent or corrupt files. |
| PlayGo Off | Disables the stub where supported; turn Force off too. |
| AMPR | Runtime for on-demand access to supported prepared packed content. |
| AMPR version | Select an available compatible runtime; change one setting at a time when troubleshooting. |
| FakeLib | Enables supported replacement compatibility libraries. |
| Emulators Only | Uses the compatibility-emulator preparation mode while preserving original content; it is not a universal fix. |
| Rebuild Cache | Regenerates managed preparation data, not the original content. Close titles first. |
| NativeGuard | Pauses applicable Monkey activity while a native title runs. |

For new package/packed local profiles without an explicit older title profile, Force PlayGo defaults on; direct plain-folder defaults are preserved. Network PlayGo Fix defaults on. Force is a separate override. Saved settings are not necessarily applied until the next preparation. Prepared settings are not proof of libraries actually loaded into a running process.

## Removal and storage inspection

Use the current owner's Home removal action. Storage Inspector is read-only and can flag possible unregistered content and estimated allocated storage. It does not automatically delete native installations, unknown content, original sources or saves. The system's own Delete action may behave differently, especially for external development installations; verify on disposable test content and compare actual free space. A missing Home entry is not proof that all physical data was removed.

## Troubleshooting

- Host unreachable: check server Start status, LAN address, allowed client, port and firewall. Do not open the port to the internet.
- Missing archive: verify the complete source directory and indexes.
- Home conflict: inspect owner and running state. Do not override a native or unknown owner.
- Loading errors: verify source integrity first, then compare supported compatibility profiles one setting at a time.
- UI unavailable after rest mode: record connection and health evidence before rebooting if possible. Recovery is not fully validated.
- Report the exact Monkey version, build ID, firmware, source format, settings, steps and expected/actual results. Use the public diagnostic action rather than uploading raw private snapshots.
