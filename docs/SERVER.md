# Monkey Network Server 1.2.0

Monkey Network Server is an integral part of Monkey Mount 4.4 SourceGuard RC3.1; the host server version remains 1.2.0. It implements the host side of Banana Network's BNP2 read-only content protocol. It does not run console software on the host.

## Source layout

The reviewed source snapshot contains the server under `Monkey-Network-Server-v1.2.0/source/`, including the Go application, Windows and Linux platform implementations, native desktop interfaces, embedded HTTP dashboard, tests and Python protocol reference. The server-specific COPYING file and Linux service examples are retained.

The source is available in the public repository. See [RC3.1 candidate review](RC3.1-REVIEW.md) for the published host archives and validation scope.

## Build the server independently

Install Go 1.23 or a compatible later version. The server has no external Go module dependencies. From the reviewed repository root:

```sh
bash build-servers.sh
```

The script runs the Go tests and go vet before producing:

| Target | File under build/server/ |
| --- | --- |
| Windows x64 desktop | MonkeyNetworkServer.exe |
| Linux x64 headless / local dashboard | monkey-network-linux-x64 |
| Linux ARM64 headless / local dashboard | monkey-network-linux-arm64 |

For the optional Linux x64 GTK3 desktop build, install the C compiler, pkg-config and GTK3 development package, then run:

```sh
MONKEY_BUILD_GTK=1 bash build-servers.sh
```

Output: `build/server/monkey-network-desktop`. On Windows, with Go installed, run `build-server.ps1` from PowerShell to build only the Windows desktop executable.

The console build is not required to build the host server. The root `build-all.sh` builds both, once the console's pinned local inputs are available.

## Deploy and operate

Use a trusted LAN only. Select the complete prepared content directory in the native desktop GUI, set the bind address to the host LAN IPv4, configure the allowed client IPv4 and BNP2 port (default 18773), save and start. Add more library roots with unique aliases if required. Do not expose BNP2 to the internet.

Linux headless example:

```sh
./build/server/monkey-network-linux-x64 --config /path/to/monkey-server.json \
  --root /path/to/library --bind HOST_LAN_IP --allow CONSOLE_LAN_IP \
  --port 18773 --no-ui
```

Replace the example paths and address placeholders. Configuration is persisted; retain a backup before changing it. The optional CLI browser dashboard binds to the host's loopback interface on HTTP port 18774 by default; it is distinct from the console-hosted management interface accessible from a computer on the trusted LAN. The `--no-ui` flag disables the HTTP listener. The provided systemd example must be adapted to a non-root service account, binary location, configuration path and storage permissions before enabling it.

Keep the host and network connection available while using network-hosted content. Close running titles before changing the library, configuration or server process. BNP2 does not provide transport encryption or cryptographic client authentication. Use host firewall rules and network isolation.

On the console, use the matching host address and BNP2 port in Banana Network, test the connection, then browse the library. See [USAGE.md](USAGE.md) for the SourceGuard workflow.

## Validation and release limitations

The RC2 review records successful Go unit tests, go vet, Linux x64/ARM64 headless and Windows x64 desktop cross-compilation, and five Linux x64 protocol integration tests. These are not Windows or ARM64 runtime certification. The earlier Linux GTK desktop test was performed under Xvfb; the current source review did not rerun it. On 2026-12-08 the maintainer reported successful completion of the full clean review build, including the three default server targets. The maintainer subsequently reported a successful optional GTK build and verified historical private download staging for all four server variants. The four variants were subsequently published with RC3.1. On 2026-12-09 the maintainer reported a fresh main checkout, successful host unit tests and all four host builds; see [RC3.1 candidate review](RC3.1-REVIEW.md). New host runtime testing, license and artifact review remain pending. The console and server are released together, while either may be rebuilt independently.

## Community performance testing

Community testing with faster network connections is welcome, especially with a compatible 10GbE USB network adapter on the console connected to a 10GbE LAN. Adapter compatibility and actual throughput have not been verified. A 10 Gbit/s USB interface alone does not guarantee 10GbE performance. A related independent project worth testing is [tom-ps5-usbnet by wujiezero](https://store.brewology.com/ps5/tom-ps5-usbnet/), an experimental user-space driver for Realtek 2.5/5/10GbE USB Ethernet adapters. Banana Network uses standard TCP/IP sockets and has no fixed 1 Gbit/s link-speed cap in its connection code. Any faster network path accessible to both Monkey Mount and the AMPR streaming runtime may improve performance without link-speed-specific changes. The separate user-space lwIP stack may require integration; interoperability has not been tested.
