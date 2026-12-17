<div align="center">

<img src="docs/cruxy-256.png" width="128" alt="Cruxy logo">

# Cruxy

**A light, native Discord client for Windows, written in Rust.**
Purple, black and see-through, with a game overlay, quests and plugins. No Electron, no browser inside.

[**⬇ Download for Windows**](https://github.com/saifothelegend/Cruxy/releases/latest/download/CruxySetup.exe) ·
[Website](https://saifothelegend.github.io/Cruxy/) ·
[Releases](https://github.com/saifothelegend/Cruxy/releases)

![Rust](https://img.shields.io/badge/rust-1.98%2B-dea584?logo=rust)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-8b5cf6)
[![License](https://img.shields.io/badge/license-PolyForm%20Noncommercial-a855f7)](LICENSE)

</div>

> [!WARNING]
> Cruxy is unofficial and is not made, endorsed or supported by Discord. Third-party clients are
> against Discord's Terms of Service and could get your account flagged. Use it at your own risk.

## ✨ What's in it

- **Native and light.** Rust and egui drawing with OpenGL: one small program, tens of MB of
  memory instead of hundreds.
- **Purple, black and transparent theme**, with the **Animations** and **Transparency** plugins
  and a **wallpaper search** for the background.
- **Custom app icon**: search free icons online (Iconify) or use a picture of your own, for the
  taskbar, the notification area and the Start menu, desktop and pinned shortcuts.
- **Game overlay**, like Discord's, set up in Settings → Plugins → Game Overlay:
  - who's in your call, with speaking rings, mute and deafen marks, and who's live;
  - **avatar decorations**, and **animated avatars and decorations that move while that person
    talks**;
  - a lock key (Shift + \` by default, change it to any combination) to unlock the overlay, use
    its buttons (mute, deafen, camera, Go Live, leave) and **drag each piece (voice, game &
    quests, videos) to its own spot**;
  - large or small avatars, names always / while speaking / never, everyone or only who's
    talking, text chat notifications in any corner, opacity and size;
  - its own click-through window on top of the game: **nothing is injected into the game**, so
    anti-cheat has nothing to see. It shows over windowed and borderless games (not exclusive
    full screen), and costs about 1 % of one CPU core.
- **Game activity** from the games you run, and **quests**: progress is reported while the
  game is really running, and finished quests can be claimed in the app.
- **Voice messages**: record one with the mic button in the message box and it's sent as a
  real Discord voice message (Ogg Opus with its waveform, like the phone apps). Voice messages
  in chat play with a waveform you can click to skip around, and 1×, 1.5× or 2× speed.
- **Favourite GIFs from chat**: hover a GIF in any message and click its star to add it to (or
  remove it from) your Discord favourites, as in Discord.
- **USRBG** plugin (as in Vencord): custom profile banners from the USRBG database, on profile
  cards and voice tiles.
- **Server Notifications** plugin: pick the servers you want notifications from and the rest
  are muted for you.
- **Plugins** inspired by Vencord: message logger, silent typing, translate, text replace and
  more, each switched on and off in Settings.
- Voice and video calls, Go Live, cameras, DMs, threads, forums, stickers, emoji and the rest of
  Discord's everyday features.

## 📦 Install

1. Download **[CruxySetup.exe](https://github.com/saifothelegend/Cruxy/releases/latest/download/CruxySetup.exe)**.
2. Run it. It installs for your Windows account only (no administrator rights) and adds Cruxy to
   the Start menu.
3. The installer isn't code-signed, so Windows SmartScreen may warn you: choose
   **More info → Run anyway**. Each release lists the file's SHA-256 checksum so you can check
   your download (`Get-FileHash CruxySetup.exe`).

Uninstall it from Windows Settings → Apps → Installed apps.

## 🛠️ Build from source

Cruxy builds on Windows with Rust 1.98 or newer and the MSVC toolchain. Install the tools once, in
PowerShell:

```powershell
winget install -e --id Rustlang.Rustup
winget install -e --id Git.Git
winget install -e --id Kitware.CMake
winget install -e --id LLVM.LLVM
winget install -e --id NASM.NASM
winget install -e --id Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

NASM's installer doesn't add itself to PATH, so add it, then open a new terminal:

```powershell
[Environment]::SetEnvironmentVariable("Path", [Environment]::GetEnvironmentVariable("Path", "User") + ";$env:LOCALAPPDATA\bin\NASM", "User")
```

Then get the code and run it:

```powershell
git clone https://github.com/saifothelegend/Cruxy.git
cd Cruxy
cargo run --release -- --demo   # demo with simulated servers, no account needed
cargo run --release             # log in with your Discord account
```

`build-installer.cmd` builds everything and writes `dist\CruxySetup-<version>.exe` with its
`.sha256`.

## 🔒 Privacy

Your login token is kept in Windows Credential Manager and only ever sent to Discord. Cruxy talks
to Discord's servers, to the media hosts Discord's own client loads from (pictures, GIFs, embeds),
to Wallhaven when you use the wallpaper search, and to Iconify when you search for an app icon.
It has no analytics, no telemetry and no update server.

## 🙏 Credits

Cruxy is a custom build of **[RustCord](https://github.com/VRonGitHub/RustCord)** by
**VRonGitHub**, the native Rust Discord client it is built on, with the theme, overlay, quests,
plugins and other changes listed above.

## 📜 License

Cruxy is released under the [PolyForm Noncommercial License 1.0.0](LICENSE), as RustCord is:

- ✅ Use it, change it and share it for free, for anything noncommercial.
- ✅ Every copy keeps the original Required Notice:
  `Required Notice: Copyright (c) 2026 VRonGitHub (https://github.com/VRonGitHub/RustCord)`
- ❌ No commercial use: you may not sell it or use it to make money.

The voice crate (`crates/voice`) stays under MIT OR Apache-2.0 (see its
[NOTICE](crates/voice/NOTICE.md)). Third-party code and assets keep their own licences: see
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Discord's name, logo, artwork and fonts belong
to Discord Inc. and its licensors and aren't covered by this licence.

<div align="center">
<sub>Made with Rust. Not affiliated with Discord Inc.</sub>
</div>
