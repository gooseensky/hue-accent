# Hue Accent

Hue Accent matches selected Philips Hue lights to the Windows accent color. It changes only color and leaves power and brightness alone.

Requires Windows 10 or 11 x64, a Hue Bridge with API v2, and color-capable lights on the same local network.

## Getting started

1. Keep `hue-accent.exe` in a permanent folder and open it. To build it yourself, see Development below.
2. Select a discovered bridge or enter its private IPv4 address. Confirm the address in the Hue app under Settings → Bridges. Pair only on a trusted network.
3. Press the bridge button, then press Enter within 30 seconds.
4. Choose light numbers such as `1,3` or enter `all`. Confirm with `y` to start now and at sign-in.
5. Turn on a selected light and change **Settings → Personalization → Colors → Accent color**. Hover over the tray icon for status.

If upgrading from 0.1, end the old hue-accent.exe monitor in Task Manager before replacing the executable at the same path. Open the new version and select 5 to restart with the saved pairing.

## Controls

Click the tray icon for settings. Right-click to pause, resume or quit until the next sign-in. Pause survives a restart. If the icon is hidden, open the executable directly.

| Option | Action |
| --- | --- |
| 1 | Choose lights again and enable sync |
| 2 | Pair a bridge again, including after an IP or certificate change |
| 3 | Stop, remove sign-in startup and forget the local pairing |
| 4 | Pause or resume without changing settings |
| 5 | Restart the monitor |

## How sync works

During Hue Sync video, game or music sessions, Hue Accent skips selected lights the bridge reports as streaming. The tray tooltip shows how many are streaming. Other selected lights continue following Windows. When streaming ends, Hue Accent reapplies the current accent to those lights, waiting until they turn on if needed. Manual pause still takes priority.

The monitor sleeps until a Windows accent notification, a control file change, a Hue event or a scheduled check wakes it. It checks the accent every ten seconds as a fallback. Hue power and mode events trigger a refresh for selected lights. Live mode also checks the bridge every two minutes, or every ten seconds while streaming is detected or the event stream is disconnected. Failed requests retry with delays up to one minute.

Manual color changes normally last until the accent changes, the light cycles off and on, or sync resumes or restarts. Recovery after a failed bridge read can also reapply the accent. Color matching depends on the bulb's gamut. Black maps to neutral white at the existing brightness.

## Privacy and troubleshooting

Discovery uses local mDNS. The first connection trusts the address you verify. Subsequent HTTPS requests check the saved certificate before sending the app key. Windows DPAPI encrypts settings under `%LOCALAPPDATA%\HueAccentRust`. The current user's Run registry key holds the startup command.

If discovery finds nothing, enter the bridge address manually. If the certificate changes, verify the address before pairing again. For removal, select 3, delete the program and settings folder, and revoke bridge authorization separately if desired.

## Development

Use Rust 1.91 or later with Windows build tools.

    cargo test --locked
    cargo build --release --locked

Run `target\release\hue-accent.exe`. Core tests run on Linux too. Windows tests cover DPAPI and exclusive monitor locking. The loopback test uses a mock bridge. Test discovery, pairing, sign-in startup, tray controls and physical light behavior on your network.

### Redeploy the Windows monitor

For an existing installation at `%LOCALAPPDATA%\Programs\Hue Accent\hue-accent.exe` with a saved pairing, run this from the repository root.

    cargo deploy

Cargo builds the locked release before stopping the monitor. Deployment replaces the installed executable, starts it even if previously stopped, and checks its ready signal. If startup fails, deployment restores the previous executable and restarts it if it was running. Pairing, pause state and the sign-in entry stay unchanged. A running monitor can change real lights.

### VS Code on Windows

Open the repository folder after installing stable MSVC Rust with rustup.
The workspace adds `%USERPROFILE%\.cargo\bin` to PATH for new integrated terminals and shell tasks.
If an existing terminal cannot find `cargo`, choose **Terminal → New Terminal**.
Install the recommended rust-analyzer and Microsoft C/C++ extensions.

- **Ctrl+Shift+B** builds the debug executable.
- **F5** starts debugging the selected configuration. **Ctrl+F5** runs it without debugging. Both build first.
- Choose **Hue Accent: Setup** for interactive prompts in the terminal. Choose **Hue Accent: Monitor** to debug the background loop directly after pairing.
- Use **Tasks → Run Task** from the Command Palette to run **Hue Accent: Run** or **Hue Accent: Test**.

Debug builds share your saved pairing and control real lights. Confirming setup registers the debug executable at sign-in and starts a separate monitor. Stop that process before rebuilding or starting another monitor. For regular use, complete setup from the release executable in its permanent location.

## License

Hue Accent is licensed under the [MIT License](LICENSE).
