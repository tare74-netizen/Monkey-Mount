Monkey Network Server 5 - Native Windows development build
========================================================
One executable: the original Rust DATA and CONTROL server, the local HTTP
management API and a Win32 desktop (no browser or WebView required).
Close the window to keep the server in the notification area. Restore via
the tray icon; use Stop server to exit. If the tray cannot be created,
closing the window stops the server. --headless retains HTTP management;
--no-ui disables both management and desktop. --help and --version remain.

Stop the existing instance before installing; never run two servers on the
same ports. Existing configuration and learning data are not installer
payload and are not deleted by uninstall. Existing scheduled tasks are not
modified. A new per-user startup shortcut is optional, only when no old
task is detected. No automatic firewall or network configuration changes.

This development build displays saved title/default SSD policy and the
observed MCS2 running report separately. It does NOT acknowledge an applied
policy revision. Live application of all PS5 settings is not implemented.
Never interpret saved policy as proof that a running game has applied it.

Build: cargo build --offline --locked --release --target x86_64-pc-windows-gnu
in network-server/5.0.0-dev/rust. Copy MonkeyNetworkServer.exe and this file
to a separate payload folder. Run build-installer.ps1 on Windows with
-Payload and -Output. Inno Setup 6 is required; the script does not install it.
