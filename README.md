# Winotch

A MacBook-style notch for Windows, written in Rust. It hides at the top of the screen and springs open when your cursor touches the top edge.

## Features

- **Now Playing**: album art, title, synced lyrics, a seekable progress bar and controls for anything that plays media (Spotify, browsers, VLC...). There is a live spectrum in the closed notch.
- **Volume and media keys**: Winotch's own volume pop-up replaces Windows' flyout (you can turn this off in the tray menu).
- **Alerts**: Windows notifications, plus your phone's notifications with **inline replies**.
- **Clipboard history**: your last 15 copies. Copies that password managers mark as private are skipped, and history lives in memory only.
- **Claude Code agents**: see your sessions working, needing you or finished. Allow or Deny permission prompts, answer Claude's multiple-choice questions and, optionally, type a follow-up when it finishes, all from the notch.
- **Phone link**: pair an Android phone through the free [KDE Connect](https://kdeconnect.kde.org/) app to share notifications (with replies), files, links, clipboard and music in both directions, see the phone's battery, or ring the phone.
- **More**: file shelf (drag files onto the notch, drag them out later), timer and Pomodoro focus mode, system stats, webcam mirror, quick toggles (Wi-Fi, Bluetooth, dark mode, mic...), Bluetooth device batteries, mic and camera privacy dots, calendar with a Join button for Teams, Meet, Zoom and Webex.
- **Themes**: Auto, Dark, Light, Translucent, Glass and Frost (real background blur), plus six accent colours.

## Install

1. Download `winotch.exe` from the [latest release](https://github.com/lucif3r-d3vil/winotch/releases/latest).
2. Put it somewhere permanent, for example `%LOCALAPPDATA%\Programs\Winotch\`. If you connect Claude Code, its hooks point at this path.
3. Double-click it. Winotch lives in the tray; hover the top-centre edge of the screen (or press **Ctrl+Alt+N**) to open the notch.

The exe is not code-signed yet, so Windows SmartScreen may say *"Windows protected your PC"*. Click **More info → Run anyway**. You can also build it yourself (see below).

**Requirements:** Windows 11. Windows 10 (version 2004 or later) should work but is untested.

### Optional features (all off until you turn them on)

| Feature | Where | What it changes |
|---|---|---|
| Start with Windows | Tray menu | Adds a `HKCU\...\Run` entry |
| Connect Claude Code | Tray menu | Adds Winotch's hooks to `~/.claude/settings.json` (a backup is saved first) |
| Reply to Claude from the notch | Tray menu | After Claude finishes, its session waits up to 2 minutes for a reply typed in the notch. Leave this off if you run `claude -p` from scripts, or set `WINOTCH_NO_REPLY=1` for them |
| Phone link | More → Phone → *Turn on phone link* | Listens on your local network (TCP/UDP 1714–1764). Windows may ask you to allow it on private networks |
| Send copies to the phone | More → Phone | Sends what you copy on the PC to the paired phone |

### Phone link setup

1. Install **KDE Connect** on your Android phone (Play Store or F-Droid).
2. Be on the same Wi-Fi as the PC. On Tailscale, use *Add devices by IP* in the app with the PC's address shown in Winotch.
3. Turn on the phone link in Winotch (More → Phone), then pair from the app or from Winotch and accept on the other side.
4. For notifications and phone music, allow KDE Connect **Notification access** in the app's settings on the phone.

## Privacy and security

Winotch runs locally. It has no telemetry, no accounts and no cloud.

- **Network:** the only internet request is to [lrclib.net](https://lrclib.net), which receives the title and artist of the song you're playing so Winotch can fetch synced lyrics. The phone link talks only to devices on your local networks (private ranges and Tailscale), over TLS.
- **Phone link security:** each side has a self-signed certificate. When you pair, the phone's certificate is saved, and afterwards only that exact certificate is accepted (the KDE Connect model). Unpaired devices can only ask to pair; pairing requests are rate-limited, and packet size and connection counts are capped.
- **What a paired phone can do:** what KDE Connect allows. It can send files (saved to Downloads and marked as downloaded from the internet, so Windows warns before running them), open `http(s)` links in your browser, set your clipboard, and control media and volume. Only pair phones you own.
- **Local data Winotch reads:** Windows' notification history (`wpndatabase.db`, read-only), media sessions, your calendar (read-only), the clipboard, and the strip of screen behind the notch (for the Glass and Frost blur). All of this stays in memory; nothing is uploaded or saved, except the file shelf list and settings.
- **Keyboard:** a low-level keyboard hook reacts **only** to the volume and media keys, so it can replace Windows' pop-up. Other keys are never read or logged.
- **Camera:** only while the Mirror tab is open. Frames are never saved.
- **Claude Code:** the hooks pass session status and prompts between Claude Code and Winotch through files in `~/.claude/winotch`. Any program running under your own Windows account could write those files, as it could edit anything else you own.
- **Stored data:** `%LOCALAPPDATA%\Winotch` holds settings, the shelf list, a small log, and the phone-link keys and paired devices.

Antivirus software can flag Winotch heuristically, because it combines a keyboard hook, clipboard monitoring, screen capture and a network listener in one unsigned exe. If that happens, build it from source or report the false positive to your antivirus vendor.

Found a security problem? Please open a [private security advisory](https://github.com/lucif3r-d3vil/winotch/security/advisories/new) rather than a public issue.

## Uninstall

Tray menu → **Uninstall Winotch...** removes the Claude Code hooks, the startup entry, the phone-link firewall rules (if any) and all of Winotch's data. Then delete `winotch.exe`.

## Build from source

You need Rust (stable, MSVC toolchain) and the Visual Studio Build Tools with the C++ workload and a Windows SDK.

```
git clone https://github.com/lucif3r-d3vil/winotch.git
cd winotch
cargo build --release
```

The exe is `target\release\winotch.exe`, and it has no other runtime files (fonts and icon are built in).

## Credits

- [Inter](https://github.com/rsms/inter) typeface, SIL Open Font License 1.1 ([`assets/OFL-Inter.txt`](assets/OFL-Inter.txt)).
- Phone link speaks the [KDE Connect](https://invent.kde.org/network/kdeconnect-meta) protocol. Winotch is not affiliated with KDE.
- Synced lyrics from [LRCLIB](https://lrclib.net).

## License

[MIT](LICENSE)
