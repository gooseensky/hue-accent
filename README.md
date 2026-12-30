# Hue Accent

Sync color-capable Philips Hue lights with the Windows 10/11 accent color over the local network. Requires a Hue Bridge with API v2.

## Setup

1. If the previous Go edition is running, open it and choose 3 to stop it first. This edition uses separate settings and needs fresh pairing.
2. Keep hue-accent.exe in a permanent folder and open it. Use a trusted network. Find the bridge IPv4 address in the Hue app under Settings → Bridges or in your router's device list.
3. Enter that address, press the bridge button and press Enter within 30 seconds.
4. Choose light numbers such as 1,3 or enter all. Confirm with y to start now and register the program at sign-in for your Windows account.
5. Turn on a selected light and change Settings → Personalization → Colors → Accent color. Allow a few seconds.

The monitor reads the DWM AccentColor value and polls lights four seconds after each check. It sends only color when the accent changes, the monitor starts or a selected bulb is observed turning on. Manual scenes persist between those events. Bulb gamut limits the match. Black maps to neutral white. Brightness and power stay unchanged.

## Privacy and removal

Initial pairing trusts the supplied local address. Subsequent HTTPS requests check the saved bridge certificate before sending credentials. Windows DPAPI encrypts settings under %LOCALAPPDATA%\HueAccentRust. Reopen for the latest status, to reselect lights (1), or to pair again after a certificate or address change (2).

Choose 3 to delete local pairing and the HueAccentRust entry in the current user's Run registry key. After the current check finishes you can delete the executable and settings folder. Revoke the bridge authorization separately if desired.

## Development

Use stable Rust 1.91 or later with Windows build tools.

    cargo test --locked
    cargo build --release --locked

Run target\release\hue-accent.exe. Core tests also run on Linux.
