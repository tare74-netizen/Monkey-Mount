# Monkey Network Server v4.4-dev-rc49free (Rust)

Monkey Incorporate · Development preview for Monkey Network Server 5.

The Rust server keeps DATA (BNP2 TCP 18773) separate from the local HTTP
Management dashboard (TCP 18774) and optional CONTROL (TCP 18775).
It supports live telemetry and title-specific persistent learning, SSD
planning and CONTROL coordination with compatible clients. Physical-console
integration and extended stability testing remain open.

## Distribution

The previous native/Go executable and GTK launcher are not used in the new
Rust packages. All four editions contain the same Rust engine:

| Edition | Package |
| --- | --- |
| Windows x64 Desktop | `MonkeyNetworkServer-Windows-x64-Setup.exe` |
| Linux x64 Desktop | `monkey-network-server-desktop_*_amd64.deb` |
| Linux x64 Server | `monkey-network-server_*_amd64.deb` |
| Linux ARM64 Server | `monkey-network-server_*_arm64.deb` |

See [installation and migration instructions](../../packaging/README.md).
The [distribution workflow](../../.github/workflows/network-server-packages.yml)
builds and checks candidate packages. The published older 1.3.0-dev release
is not automatically replaced by this development branch.

## Manual Rust launch

From the Rust source directory, build with `cargo build --locked --release`.
The binary supports `--config PATH`, `--no-ui`, `--version` and `--help`.
Use a writable state directory with an explicit config file. Without a config,
the default binds to loopback, shares no libraries and has CONTROL disabled.

Open http://127.0.0.1:18774/ to configure library paths, allowed client IPv4
addresses, LAN bind address, telemetry and CONTROL. Save and restart when
requested. The local dashboard does not require a separate web server.
Keep DATA and CONTROL on a trusted private network and restrict clients
in the host firewall; these protocols are not internet-facing services.

Learning data resides in the config directory's sibling `learning/`.
Back up and preserve both configuration and learning data during upgrades.
The installation packages do not delete stored learning profiles.
