# Monkey Network Server 4.4-dev-rc49free — distribution

Development release candidate. All four editions contain the same Rust engine and
local web dashboard, with different launch/service integration. No Go engine,
WSL, Rust toolchain, GTK runtime or separate web server is required on the target.

| Edition | Package | Startup |
|---|---|---|
| Windows x64 Desktop | `MonkeyNetworkServer-Windows-x64-Setup.exe` | Start menu / optional sign-in |
| Linux x64 Desktop | `monkey-network-server-desktop_*_amd64.deb` | Applications menu / optional user service |
| Linux x64 Server | `monkey-network-server_*_amd64.deb` | systemd |
| Linux ARM64 Server | `monkey-network-server_*_arm64.deb` | systemd |

Linux packages target Ubuntu 24.04 (64-bit) and compatible Debian-family systems
with glibc 2.39 or newer. Desktop and headless packages are alternatives on one
host, not two independent instances. Windows builds are unsigned; check the
published SHA-256 manifest and review the source before installation.

## First launch

Start with the included defaults: loopback-only DATA and management, CONTROL
off, no game folders. Open **http://127.0.0.1:18774/** on the server computer.
Add the library directory, set the server LAN IPv4 address, enter allowed PS5
addresses, enable CONTROL and choose Learn or Deep Learn as needed. Save and
restart when prompted by the dashboard. Do not copy the default config over an
existing installation. Management stays loopback-only. DATA and CONTROL are
not encrypted/authenticated internet services; never expose them publicly.

Windows Setup includes the Monkey mascot icon on its shortcuts, installer and notification-area tray. Start at sign-in is checked by default and can be disabled in Setup or the tray menu. Closing the browser leaves the tray and server running; Exit and stop server closes both. Windows Setup supports optional private-network firewall permission (TCP 18773
and 18775, local subnet) with explicit administrator approval. Management is
not opened in the firewall. The Start menu also has restart, stop and firewall
actions. Windows Stop/Restart terminates the owned server process; close active
clients first. Recent unflushed observations may be lost, while saved files
remain intact. Windows does not need an administrator account for ordinary use.

Linux Desktop: install the matching .deb with the graphical package manager
or `sudo apt install ./monkey-network-server-desktop_..._amd64.deb`. Open the
application menu. Right-click desktop actions for restart, stop, and automatic
start at login. Stop the desktop server before removing the package.

Linux Server: install the matching .deb with `sudo apt install ./<file>.deb`.
It runs as the dedicated unprivileged monkey-network account, which must be
granted read/traverse permission to your chosen library directories. Do not
change library ownership recursively. On a headless host, use an SSH tunnel
from your workstation: `ssh -L 18774:127.0.0.1:18774 user@SERVER`, then open
the local dashboard URL. Restart with
`sudo systemctl restart monkey-network-server.service`. Restrict 18773/18775
to the intended client addresses in the host firewall.

## Persistent settings, updates and old versions

- Windows: `%LOCALAPPDATA%\MonkeyNetworkServer\monkey-server.json` and sibling
  `learning\`. Installer updates leave this directory alone.
- Linux desktop: `~/.local/share/monkey-network-server/monkey-server.json` and
  sibling `learning/`.
- Linux server: `/var/lib/monkey-network-server/monkey-server.json` and sibling
  `learning/`. Uninstall does not remove these files.
- Keep backups of both the config and learning directory before updates.
- Stop the old Go/native server and disable its old auto-start before starting
  this Rust edition. The old `--autostart`, `--root`, `--allow` arguments are
  not Rust CLI parameters. No old service/task is silently modified.
- If migrating an earlier Rust install, copy the existing compatible config
  and learning directory into the corresponding new state directory **while
  both servers are stopped** and ensure the new account can read/write them.
  Legacy native settings are not automatically assumed compatible; recreate
  the settings in the dashboard. The interactive Windows installer detects the known legacy native scheduled tasks (one matching MonkeyNetworkServer.exe action with --autostart), offers to back up the executable and task XML, stops only that installation, verifies new DATA and Management, and retires the old executable and its task. If startup fails, it restores the original task state when safe. The old directory and all library and learning data are retained. Unrecognized installations are not automatically removed. Never delete the original state during migration. Remove the optional Windows private-LAN rule from the Start menu
  before uninstalling if it was added.
- Linux Server package does not start over an existing listener. After stopping
  the previous server and migrating, run
  `sudo systemctl enable --now monkey-network-server.service`.

## Build and verification

The repository workflow builds on Windows x64, Linux x64 and Linux ARM64.
It runs Rust tests and a local listener smoke test before packaging. The Linux
x64 build is reused in both Linux x64 packages. The release candidate artifacts
have SHA-256 checksums. No GitHub public release is created automatically.
Installer integration and physical PS5 game execution must still be verified
before calling a candidate a production-ready release.
