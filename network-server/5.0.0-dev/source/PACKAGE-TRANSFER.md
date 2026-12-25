# Copy a network package to the local SSD

Build both development branches with package transfer support. The version string alone does not establish support. Older servers can continue to provide their existing catalogue features. This feature does not change archive reads, the Monkey Engine decoder or the SSD block cache.

## Enable on a trusted LAN

1. Build the Go server from the source directory on dev/network-5.x.x.x with `go build -o monkey-network-server .`. Keep the existing client allowlist restrictive. Enabling this feature lets admitted clients read whole eligible packages in the configured shares. A transfer ID is a revision reference, not a password.
2. Set `MONKEY_PACKAGE_READ=1` in the server process environment and restart it when idle. For systemd, use a service override with `[Service]` and `Environment=MONKEY_PACKAGE_READ=1` on separate lines. Remove the setting and restart to disable transfers. The default is off.
3. Build the management application from dev/monkey-mount-5.x.x.x. Under its private directory `/data/monkey-management-v1`, create a directory named `package-inbox` with mode 0700. Write a decimal MiB limit in `package-inbox-mib` alongside that directory. The allowed range is 1 through 4194304. Reserve space for other activity separately. The limit does not measure free disk space.
4. Add `/data/monkey-management-v1/package-inbox` as its own library root line at the end of `/data/monkey-management.conf` (maximum 16 roots). Restart management and make sure this path is selected under scan paths. Keep the parent private.

## Copy and review

While idle, refresh the network catalogue, select a transferable PKG or FPKG and confirm **Copy package to SSD**. Keep the page open. The client requests up to 4 MiB per step using BNP2 operation 8. The server checks the catalogue revision on each read. Ordinary operation 3 remains unavailable for packages. Cancellation takes effect between steps. A stalled copy expires after 60 seconds of inactivity when management checks the job.

The client checks size, header type and title ID before publishing the local file. These checks do not authenticate the payload. Review the local entry before any separate installation action. Copying neither installs nor launches the package.

Completed copies remain in the inbox and count toward the limit. A duplicate destination is refused. After an abrupt process exit, stop management and inspect any leftover revision directory before removing an abandoned .partial file and its empty directory. Never delete a source package as part of recovery. No automatic eviction is performed.
