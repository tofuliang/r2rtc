# ARMv7-musl procd deployment

The generated package installs the stripped static ARMv7 binary at
`/usr/bin/r2rtc`, its procd service at `/etc/init.d/r2rtc`, and the initial
configuration at `/etc/r2rtc/config.toml`. The service writes both stdout and
stderr to procd logging, asks procd for at most five respawn retries, and gives
the process three seconds to handle `TERM`.

Build instructions:

```sh
cargo build --all-targets --all-features
cargo test --all-targets --all-features
cargo clippy --all-targets --all-features -- -D warnings
cargo fmt --all -- --check
tools/cross/check-armv7.sh
```

Verify the built binary metadata with:

```sh
target/release/r2rtc -v
```

When building from a source archive without `.git`, set `R2RTC_COMMIT_ID` to the hexadecimal source commit ID.

Run `tools/package.sh` on the build host, then `tools/test-package.sh`. Copy the
resulting `dist/r2rtc-armv7/rootfs` tree to a trusted staging host. Install with
`tools/install.sh PACKAGE_ROOT /` and enable/start it with the device's normal
`/etc/init.d/r2rtc enable` and `/etc/init.d/r2rtc start` flow.

The ARMv7 script emits the static K2 artifact and verifies its ELF properties.
The packaging scripts consume the same release output.

`config.toml` contains only the local CamApp Unix socket subscription and HTTP
listener settings. Repeated installs preserve an existing configuration. A
conflicting existing binary or init script is rejected rather than overwritten.

`tools/uninstall.sh /` removes the executable and service definition but
preserves `/etc/r2rtc/config.toml` for rollback or later reinstall. It is safe
to run repeatedly. To roll back, uninstall, stage the previously verified
package, reinstall it, and restart the service.

Firmware OTA updates may delete or replace `/usr/bin`, `/etc/init.d`, the CamApp
Unix socket contract, or custom configuration. Stop the service before an OTA,
retain an off-device backup of the package and configuration, then re-run package
verification and install after the update. Device compatibility must be verified
against the target firmware after every publisher protocol or ABI change.
