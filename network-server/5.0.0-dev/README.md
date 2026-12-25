# Monkey Network Server 5.0.0-dev

Monkey Incorporate · Development preview for Banana Network

The server learns which packed ranges clients request repeatedly. A compatible Monkey Mount 5 client can request up to 64 ranked ranges per archive over BNP2 operation 6 without downloading the game data. The first plan can be empty. Reopen the title to fetch an updated plan.

Adaptive Network uses the client's shared read map to match USB blocks and fill its SSD cache during confirmed idle time. Enable SSD assistance for the title and configure a writable cache with a positive limit. Ordinary network reads remain available to older clients.

## Package discovery in Monkey Mount 5

On rescan, clients that see `package_catalogue_v1` in server statistics can request a separate metadata catalogue with BNP2 operation 7. Configured library roots now expose standalone .pkg and .fpkg names, sizes, recognized header types and available title IDs to allowed clients. Keep private files outside shared roots. No payload reads are added for these standalone packages. Files inside existing archive directories retain their previous access rules.

Banana Drive groups entries by title ID. A title launch refers to an already installed application. Network package installation is unavailable. A file extension is a label, not a compatibility check. Scans are bounded to 4096 package candidates and a 4 MiB reply. The UI flags partial results.

Older clients continue to use operation 1. Monkey Mount 5 falls back to archive browsing on 1.3.0-dev. Existing Learning settings and BNP2 port numbers remain unchanged.

## Choose a build

| System | Executable | Requirements |
| --- | --- | --- |
| Windows x64 | `windows-x64/MonkeyNetworkServer.exe` | Native desktop and tray |
| Linux x64 desktop | `linux-x64/monkey-network-desktop` | GTK 3 and glibc 2.34 or later |
| Linux x64 server | `linux-x64/monkey-network-server` | Headless |
| Linux ARM64 server | `linux-arm64/monkey-network-server` | Headless |

## Upgrade from 1.2.0 or 1.3.0-dev

1. Extract the archive into a new directory. Keep the previous executable and back up `monkey-server.json`.
2. Close active clients and stop the old server. Keep the same service account, working directory, address, port, library paths and aliases.
3. Replace the matching executable. Keep your existing systemd unit if it already points to that path. The included service files are examples with placeholders.
4. Restart the server. In Banana Network, run **Test Connection** and **Browse**.

## First launch

Use a trusted private LAN. Restrict the firewall to your client IP and TCP port 18773. BNP2 has no transport encryption or user authentication. Do not expose it to the internet.

On Windows or Linux desktop, open the desktop application, add a library folder, enter the server's LAN IPv4 address and allow the client's IPv4 address. Save settings and select **Start**. On Windows, closing the window hides the app in the tray. Use **Exit** to stop it.

For headless Linux, open the matching platform directory. Replace the example path and addresses with your own.

```sh
chmod +x monkey-network-server
./monkey-network-server --root /srv/library --bind 192.168.1.10 --allow 192.168.1.20 --port 18773 --no-ui
```

The CLI saves settings in the working directory. Use `--config /absolute/path/monkey-server.json` to select an existing file. The `--no-ui` switch disables the HTTP dashboard. Run only one instance per port and configuration file.

## Learning

Set `MONKEY_LEARNING` before launch. The default `active` mode collects observations and uses them. Choose `learn` to collect only or `off` to disable Learning. The server stores profiles under `MonkeyNetworkServer/learning` in the service user's configuration directory. Set `MONKEY_LEARNING_DIR` to choose a writable directory outside the library.

## Verification

The builds are unsigned. Linux x64 passed loopback compatibility and GTK tests. Windows x64 and Linux ARM64 were cross-compiled. Device testing remains open. Run `sha256sum -c SHA256SUMS` from the extracted directory on Linux. See TEST-RESULTS.txt for build commands and COPYING for licensing.
