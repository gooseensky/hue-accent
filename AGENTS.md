# Hue Accent

Hue Accent is a Windows 10/11 x64 tray app that matches selected Philips Hue lights to the Windows accent color.

## Working preferences

- Complete and verify work autonomously. Keep updates brief and raise blockers or necessary decisions promptly.
- Write instructions and documentation in English. Update `README.md` when user-facing behavior changes.
- Use Git for local work and synchronization, the GitHub plugin for supported operations, and `gh` for other GitHub operations. Use the browser only on explicit request or after exhausting applicable tools.

## Project layout

- `src/lib.rs` handles color conversion and per-light sync decisions.
- `src/hue.rs` handles pairing, bridge requests, certificate pinning and Hue events.
- `src/app.rs` handles Windows setup, saved settings, startup and the monitor loop.
- `src/tray.rs` owns the Win32 message loop. Keep bridge I/O off the tray thread.
- Keep icons and other static assets in `resources/`, separate from Rust code. Embed runtime assets so the executable remains self-contained.
- Keep the Windows terminal PATH in `.vscode/settings.json`. VS Code shell tasks should invoke `cargo` by name.

## Behavior to preserve

- Change only color. Leave power and brightness alone. Skip off lights and lights in entertainment streaming mode.
- Keep unaffected lights synced during Hue Sync. Restore the current accent when a participating light leaves streaming mode and is on, even if the accent is unchanged. Respect manual pause.
- Avoid repeated writes for an unchanged accent. Acknowledge successful bridge writes before caching the color. Preserve manual color changes between sync triggers.
- Keep pairing keys out of logs and source control. Preserve Windows DPAPI protection and verify the paired bridge certificate on reconnect.

## Verification

Use stable MSVC Rust 1.91 or later with Windows build tools and rustfmt. For code changes, run the checks from `.github/workflows/windows.yml` at the repository root.

```powershell
cargo fmt --check
cargo test --locked
cargo build --release --locked
```

- Add regression tests for changed behavior. The mock bridge test needs local loopback access. Windows tests cover DPAPI, monitor locking and tray icon loading.
- If a running monitor locks the release executable, build with `cargo build --release --locked --target-dir target/preview`. This leaves the running version unchanged.
- Debug and release builds share settings and can control real lights. Setup can register sign-in startup. Distinguish automated checks from live testing of pairing, tray controls and Hue Sync sessions.
