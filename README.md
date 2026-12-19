<div align="center">

<img src="docs/icon.png" width="112" alt="Winotch icon">

# Winotch

**A MacBook-style notch for Windows.** Music, notifications, Claude Code agents and your Android phone, one flick of the cursor away.

[![Build](https://github.com/lucif3r-d3vil/winotch/actions/workflows/build.yml/badge.svg)](https://github.com/lucif3r-d3vil/winotch/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/lucif3r-d3vil/winotch?color=7c5cff)](https://github.com/lucif3r-d3vil/winotch/releases/latest)
[![Downloads](https://img.shields.io/github/downloads/lucif3r-d3vil/winotch/total?color=ec4899)](https://github.com/lucif3r-d3vil/winotch/releases)
![Windows 11](https://img.shields.io/badge/Windows-11-0078D4?logo=windows11&logoColor=white)
![Rust](https://img.shields.io/badge/Rust-native-dea584?logo=rust&logoColor=white)
[![License: MIT](https://img.shields.io/badge/license-MIT-22c55e)](LICENSE)

[**⬇ Download**](https://github.com/lucif3r-d3vil/winotch/releases/latest) · [Features](#-features) · [Install](#-install) · [Privacy](#-privacy-and-security) · [Build](#-build-from-source)

<br>

<img src="docs/demo.gif" width="720" alt="Winotch opening from the top of the screen and switching between Home, Alerts, Controls and Phone">

</div>

<br>

Winotch hides at the top of your screen and springs open, with a Mac-style animation, when the cursor touches the top edge. It's a single native Rust exe (about 3 MB, ~50 MB of memory, close to 0% CPU when idle): no Electron, no runtime, no Rainmeter.

## ✨ Features

<table>
<tr>
<td width="50%" valign="top">

### 🎵 Now Playing
Album art, **synced lyrics**, a seekable progress bar, shuffle and repeat for anything that plays media: Spotify, browsers, VLC... A live spectrum dances in the closed notch.

</td>
<td width="50%" valign="top">

### 🔔 Alerts
Windows notifications and your **phone's notifications** in one list. Hover a WhatsApp or SMS message and reply right from the notch.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/compact.png" alt="Closed notch with now-playing art"></td>
<td><img src="docs/screenshots/alerts.png" alt="Alerts tab with phone and PC notifications"></td>
</tr>
<tr>
<td width="50%" valign="top">

### ✳️ Claude Code agents
See every session working, waiting on you or finished. **Allow or Deny** tool use, answer Claude's multiple-choice questions, or type a follow-up, without leaving what you're doing.

</td>
<td width="50%" valign="top">

### 📱 Phone link
Pair an Android phone through the free **KDE Connect** app: files, links, clipboard and music both ways, the phone's battery, and *Ring phone*.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/agents.png" alt="Agents tab with a permission prompt and running sessions"></td>
<td><img src="docs/screenshots/phone.png" alt="Phone section with a paired phone and a file drop zone"></td>
</tr>
<tr>
<td width="50%" valign="top">

### 🎛️ Controls
Wi-Fi, Bluetooth, Airplane, Focus, mic, dark mode and sound toggles, a volume slider, and the battery of your Bluetooth headphones, controllers and mice.

</td>
<td width="50%" valign="top">

### 🎨 Themes
Auto, Dark, Light, Translucent, **Glass** and **Frost** (real background blur, clipped to the notch's curves), plus six accent colours.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/controls.png" alt="Controls with quick toggles and device batteries"></td>
<td><img src="docs/screenshots/theme.png" alt="Theme picker with the Glass theme selected"></td>
</tr>
<tr>
<td width="50%" valign="top">

### 📋 Clipboard history
Your last 15 copies, one click to paste. Copies that password managers mark as private are skipped, and the history lives in memory only.

</td>
<td width="50%" valign="top">

### 🔊 Volume and banners
Winotch's own volume pop-up replaces Windows' flyout, and notifications drop out of the notch as banners.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/clipboard.png" alt="Clipboard history"></td>
<td><img src="docs/screenshots/banner.png" alt="A message banner dropping from the notch"><br><img src="docs/screenshots/hud.png" alt="Volume pop-up in the notch"></td>
</tr>
<tr>
<td width="50%" valign="top">

### ⚙️ Settings
Every option in one window: start with Windows, which display, fullscreen behaviour, theme, battery alerts, calendars, phone and Claude Code. Open it from the ⚙ in the notch, the tray icon or the Start menu.

</td>
<td width="50%" valign="top">

### 🔋 Battery alerts
A banner when this PC, your Bluetooth headphones, mice, controllers or your phone run low (you pick 10–30%), and when a charging laptop or phone is full.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/settings-general.png" alt="Settings window, General section"></td>
<td><img src="docs/screenshots/settings-alerts.png" alt="Settings window, Alerts and battery section"></td>
</tr>
<tr>
<td width="50%" valign="top">

### 📝 Meeting mode and notes
A countdown in the notch before calendar meetings with a Teams, Meet, Zoom or Webex link, and a reminder a minute before with **Join**, **Mute mic** and **Take notes**. Notes record your mic and the call **on this PC**, transcribe them locally with [whisper.cpp](https://github.com/ggml-org/whisper.cpp) ("You" and "Others" kept apart), and, if you add your own Anthropic, OpenAI or OpenRouter API key, turn the transcript into a summary, decisions and action items. Notes are saved as Markdown in *Documents\Winotch Meetings*.

<img src="docs/screenshots/meeting.png" alt="Meeting reminder banner with Join, Mute mic and Take notes"><br><img src="docs/screenshots/notes.png" alt="Closed notch showing Taking notes with a timer">

</td>
<td width="50%" valign="top">

### 🎚️ Volume per app
Controls → **Apps** lists everything playing sound, each with its icon, its own slider and a mute button: turn Discord down without touching Spotify. Click the volume pop-up to jump there.

### 🌦️ Weather
Temperature and conditions on Home for a city you type in Settings, the next hours on hover, and an optional *rain soon* banner. From [Open-Meteo](https://open-meteo.com): free, no account.

### 📸 Screenshots to the shelf
Print Screen, Win+Shift+S and Snipping Tool captures land on the shelf, ready to drag into a chat or send to your phone.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/mixer.png" alt="Controls with per-app volume sliders"></td>
<td><img src="docs/screenshots/weather.png" alt="Home tab with the hourly weather forecast card"></td>
</tr>
<tr>
<td width="50%" valign="top">

### ⌨️ Command bar
Press **Alt+Space** and type: launch any app (Start menu and Store apps; the ones you use most rise to the top), find files through the Windows Search index, do sums (`15% of 2400`, `(3+4)*2^3`), convert units (`5 km in mi`, `72f in c`) and, if you turn it on, currencies (`100 usd in inr`). Winotch actions too: `timer 10`, `focus`, `notes`, `ring phone`, `lock`. ↑↓ to choose, Enter to run, Esc to close. The shortcut can be changed in Settings.

</td>
<td width="50%" valign="top">

### 📞 Calls and texts
With the phone link on, an incoming call drops out of the notch with the caller's name and a **Mute ringer** button, and the closed notch shows the call's length while you talk. Missed calls land in Alerts. **Messages** (in the Phone section) lists your SMS conversations: read them, reply, or text a contact. Calls get through Focus mode; texts wait. KDE Connect can silence the ringer but can't answer or decline calls.

</td>
</tr>
<tr>
<td><img src="docs/screenshots/cmd.png" alt="Command bar with app, action, file and web results for 'note'"></td>
<td><img src="docs/screenshots/call.png" alt="Incoming call banner with a Mute ringer button"><br><img src="docs/screenshots/messages.png" alt="Messages view with a text conversation"></td>
</tr>
</table>

**And also:** 📅 **calendar links**: add Google, Outlook or iCloud calendars by their private iCal address, with no sign-in (recurring events and time zones included), and Home shows what's next · 🗂️ a file shelf (drag files onto the notch, then drag them out, *Open with*, show in folder, copy, send to your phone or zip them all) · ⏱️ timer and Pomodoro focus mode · 📊 CPU, GPU, RAM and disk stats · 📷 webcam mirror · 🟢 mic and camera privacy dots · 🔗 a *Join* button for Teams, Meet, Zoom and Webex events · 🎙️ `winotch.exe notes` starts or stops meeting notes from a script or shortcut · ⬇️ download progress · ⌨️ **Ctrl+Alt+N** to open it, scroll on the notch for volume · 🎮 hides itself in fullscreen games · ⬆️ one-click updates (Settings → About → *Update now*, or the optional daily check).

## ⬇ Install

**Installer (recommended):** download `Winotch-Setup-x.y.z.exe` from the [latest release](https://github.com/lucif3r-d3vil/winotch/releases/latest) and run it. It installs for your account only (no admin needed), adds Winotch to the Start menu and to *Apps → Installed apps*, and can start it when you sign in.

**winget:**

```
winget install lucif3r-d3vil.Winotch
```

**Portable:** download `winotch.exe` from the same release and run it from anywhere. If you connect Claude Code, its hooks point at that exe, so keep it in one place.

Winotch lives in the tray. Hover the top-centre edge of the screen (or press **Ctrl+Alt+N**) to open the notch.

> [!TIP]
> Winotch isn't code-signed yet, so Windows SmartScreen may say *"Windows protected your PC"*. Click **More info → Run anyway**. You can also build it yourself (see below).

> [!NOTE]
> **Requirements:** Windows 10 (version 2004 or later) or Windows 11, 64-bit.

### ⚙️ Optional features (all off until you turn them on in Settings)

| Feature | Settings section | What it changes |
|---|---|---|
| Start with Windows | General | Adds a `HKCU\...\Run` entry (the installer offers this too) |
| Connect Claude Code | Claude Code | Adds Winotch's hooks to `~/.claude/settings.json` (a backup is saved first) |
| Reply to Claude from the notch | Claude Code | After Claude finishes, its session waits up to 2 minutes for a reply typed in the notch. Leave this off if you run `claude -p` from scripts, or set `WINOTCH_NO_REPLY=1` for them |
| Phone link | Phone | Listens on your local network (TCP/UDP 1714–1764). Windows may ask you to allow it on private networks |
| Send copies to the phone | Phone | Sends what you copy on the PC to the paired phone |
| Calendar links | Calendar | Downloads each calendar you add from its provider every 15 minutes |
| Weather | Extras | Asks Open-Meteo for the forecast of the city you typed, about every 30 minutes |
| Currency in the command bar | Extras | Downloads exchange rates from frankfurter.dev (European Central Bank data) at most once a day, only when you convert a currency |
| Meeting notes by AI | Meetings | Sends the meeting transcript (text only) to the provider you pick, with your API key |

### 📱 Phone link setup

1. Install **KDE Connect** on your Android phone (Play Store or F-Droid).
2. Be on the same Wi-Fi as the PC. On Tailscale, use *Add devices by IP* in the app with the PC's address shown in Winotch.
3. Turn on the phone link in Winotch (More → Phone), then pair from the app or from Winotch and accept on the other side.
4. For notifications and phone music, allow KDE Connect **Notification access** in the app's settings on the phone.
5. For calls and texts, allow KDE Connect the **Phone**, **SMS** and **Contacts** permissions, and keep its *Telephony integration*, *SMS* and *Contacts* plugins on.

## 🔒 Privacy and security

Winotch runs locally. It has no telemetry, no accounts and no cloud.

- **Network:** Winotch makes only these internet requests. [lrclib.net](https://lrclib.net) receives the title and artist of the song you're playing, to fetch synced lyrics. Calendar links you add are downloaded from their provider (Google, Outlook...). If you turn weather on, [Open-Meteo](https://open-meteo.com) receives the name of the city you type (once) and then its coordinates. The first time you take meeting notes, the whisper.cpp engine (GitHub) and a speech model (Hugging Face) are downloaded and checked against pinned SHA-256 hashes before use. If you pick an AI provider for notes, the transcript text is sent to that provider with your key. If you turn on currency conversion, [frankfurter.dev](https://frankfurter.dev) is asked for the day's exchange rates (nothing about you is sent). The command bar's *Search the web* row opens Google in your browser only when you choose it. GitHub is asked for the latest version only when you click *Check for updates* or turn on the daily check; an update's installer is checked against the release's SHA-256 checksums before it runs. The phone link talks only to devices on your local networks (private ranges and Tailscale), over TLS.
- **Phone link security:** each side has a self-signed certificate. When you pair, the phone's certificate is saved, and afterwards only that exact certificate is accepted (the KDE Connect model). Unpaired devices can only ask to pair; pairing requests are rate-limited, and packet size and connection counts are capped.
- **What a paired phone can do:** what KDE Connect allows. It can send files (saved to Downloads and marked as downloaded from the internet, so Windows warns before running them), open `http(s)` links in your browser, set your clipboard, and control media and volume. Only pair phones you own.
- **Local data Winotch reads:** Windows' notification history (`wpndatabase.db`, read-only), media sessions, your calendar (read-only), the clipboard, and the strip of screen behind the notch (for the Glass and Frost blur). All of this stays in memory; nothing is uploaded or saved, except the file shelf list and settings.
- **Keyboard:** a low-level keyboard hook reacts **only** to the volume and media keys, so it can replace Windows' pop-up. Other keys are never read or logged.
- **Camera:** only while the Mirror tab is open. Frames are never saved.
- **Meeting notes:** audio is recorded only after you click *Take notes* (a red *Taking notes* indicator stays in the notch while it runs), kept in `%LOCALAPPDATA%\Winotch\meetings` while it is transcribed, and deleted afterwards. Recording other people can require their consent where you live: tell them.
- **API keys:** stored in `settings.json` encrypted for your Windows account (DPAPI), and sent only to the provider they belong to.
- **Command bar:** file results come from the local Windows Search index (your user folder, names only). Apps you launch from the bar are counted in `launches.json` so they rank higher; nothing else you type is kept.
- **Calls and texts:** with the phone link on, Winotch asks the paired phone for your contacts and recent SMS conversations, to show names and the Messages view. They are kept in memory only and are gone when Winotch quits. Turn off *Calls and text messages* in Settings → Phone to stop asking.
- **Screenshots:** Winotch watches your *Pictures\Screenshots* folder. A Win+Shift+S snip that only reached the clipboard is saved there as a PNG.
- **Claude Code:** the hooks pass session status and prompts between Claude Code and Winotch through files in `~/.claude/winotch`. Any program running under your own Windows account could write those files, as it could edit anything else you own.
- **Stored data:** `%LOCALAPPDATA%\Winotch` holds settings, the shelf list, a small log, the phone-link keys and paired devices, and (once downloaded) the speech engine and model in `whisper\`.

Antivirus software can flag Winotch heuristically, because it combines a keyboard hook, clipboard monitoring, screen capture and a network listener in one unsigned exe. If that happens, build it from source or report the false positive to your antivirus vendor.

Found a security problem? Please open a [private security advisory](https://github.com/lucif3r-d3vil/winotch/security/advisories/new) rather than a public issue.

## 🗑️ Uninstall

**Installed:** *Settings → Apps → Installed apps → Winotch → Uninstall* (or `winget uninstall lucif3r-d3vil.Winotch`). It removes the Claude Code hooks, the startup entry and the phone-link firewall rules (if any), and asks whether to delete your settings and paired phones too.

**Portable:** *Settings → About → Uninstall...* (or the tray menu) does the same cleanup and deletes Winotch's data; then delete `winotch.exe`.

## 🔨 Build from source

You need Rust (stable, MSVC toolchain) and the Visual Studio Build Tools with the C++ workload and a Windows SDK.

```
git clone https://github.com/lucif3r-d3vil/winotch.git
cd winotch
cargo build --release
```

The exe is `target\release\winotch.exe`, and it has no other runtime files (fonts and icon are built in).

## 🙏 Credits

- [Inter](https://github.com/rsms/inter) typeface, SIL Open Font License 1.1 ([`assets/OFL-Inter.txt`](assets/OFL-Inter.txt)).
- Phone link speaks the [KDE Connect](https://invent.kde.org/network/kdeconnect-meta) protocol. Winotch is not affiliated with KDE.
- Synced lyrics from [LRCLIB](https://lrclib.net).
- Exchange rates from [Frankfurter](https://frankfurter.dev) (European Central Bank reference rates).
- Speech recognition by [whisper.cpp](https://github.com/ggml-org/whisper.cpp) (MIT), downloaded on first use. Weather from [Open-Meteo](https://open-meteo.com) (CC BY 4.0).

## 📄 License

[MIT](LICENSE)
