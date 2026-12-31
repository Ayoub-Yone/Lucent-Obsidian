# Lucent Obsidian

A glass bar that replaces the Windows 10 and 11 taskbar (x64). It is the next version of [Lucent](https://github.com/Ayoub-Yone/Lucent), rewritten as one native Rust program: no WebView, no browser engine in the bar (only the full-screen music player opens one, for the video, and closes it with it).

<a href="https://ko-fi.com/ayoubyone"><img src="docs/support.png" alt="Support Lucent on Ko-fi" height="52"></a>

Lucent is free and has no ads. A tip helps keep it going.

### [Download Lucent Obsidian for Windows](https://github.com/Ayoub-Yone/Lucent-Obsidian/releases/latest)

1. On that page, under **Assets**, click `LucentObsidian_<version>_x64-setup.exe`.
2. Run it. If SmartScreen warns you (the app is not signed), click **More info**, then **Run anyway**.
3. The bar appears at the bottom of the screen. Press **Ctrl + Alt + Shift + R** at any time to get the Windows taskbar back.

[Join the Discord](https://discord.gg/y2U57CQ5CC)

![The music player pulled off the bar, with live lyrics](docs/player.jpg)

## What it does

- **Music on the bar.** The bar takes the colours of the cover and moves with the sound. Pull the player off the bar to place it anywhere, stretch it, and show the synced lyrics.
- **Lucent Stage.** The song that plays over the whole screen: its music video, the words as they are sung, a glass clock you can move and stretch, and what comes next. It can also sit behind the desktop icons while music plays.
- **Volume by scrolling.** Turn the wheel over an app's icon or over the music to change that app's volume only.
- **Pin by dragging.** Drag shortcuts (`.lnk` or `.url`), programs (`.exe`) or folders from the desktop or Explorer onto the bar. Release at the insertion marker to pin them. Keep the originals in place so the pins can open them.
- **File Shelf.** Drop files directly on the shelf to keep them one click away.
- **Games.** The bar hides in front of a game and gives its memory back while you play.
- **Your look.** Thirteen themes in glass, stone and plain colours, a bar colour or gradient of your own, six styles for the app icons, your own picture or GIF as the Start button or as an app's icon, a bar on any edge and on every screen.
- Pinned and open apps, search, calendar, weather, prayer times, system stats, clipboard history and the other widgets of Lucent.

![The themes of Lucent Obsidian](docs/themes.jpg)

## Coming from Lucent

Press the update button in Lucent's Settings, or run the installer above. Lucent Obsidian takes its place: the old app is uninstalled and your settings, pinned apps, widgets and pictures are copied on the first start. The old data stays in `%APPDATA%\lucent` as a backup.

If you installed Lucent with the `.msi` file, Windows asks for administrator rights to remove it.

**Tray icons.** Drag an icon from Hidden icons to a gap between apps. A check mark shows where you can pin it. Press Esc or release away from the bar to cancel. Right-click a pinned icon to open its menu or remove it. Lucent remembers its position while the app is closed.

For custom CSS and recipe import and export, see [Lucent 2.1.6](https://github.com/Ayoub-Yone/Lucent/releases/tag/v2.1.6).

## Good to know

- Windows 10 or 11, 64-bit. Live glass needs Windows 10 version 2004 or later; older builds keep a frosted surface.
- **Ctrl + Alt + Shift + R** gives the Windows taskbar back at any time.
- Updates: the app checks this repository's releases and installs one only when you ask for it. Each update is checked against a SHA-256 hash and a signature before it runs.
- No telemetry. Your data stays in `%APPDATA%\lucent-obsidian`.
- A Start menu tile that opens a website gets that site's own icon: Lucent asks the site for it (and whatever address the site keeps its icon at), never a favicon service, and keeps a copy.
- Lyrics are off by default: turning them on sends the artist, title, album and length of the song that plays to free lyrics services: [LRCLIB](https://lrclib.net), LyricsPlus and Unison, then Binimum, lrcmux, Kugou and NetEase when none of those has its words timed.
- Lucent Stage goes online only while it is open (its wallpaper mode is off by default). It sends the artist and the title to YouTube to find the video, which YouTube's own player shows, to the lyrics services above and to Deezer's public catalogue, and it loads fonts from Google Fonts. [SponsorBlock](https://sponsor.ajay.app) says which parts of a video are not the song: it gets the start of a hash, never the video. To show the next songs, Lucent reads the queue that Deezer, Kernl or Liner keeps on this PC, or asks Spotify or YouTube Music for the playlist that plays. With Kernl, a click on an earlier song sends its artist and title to YouTube Music to find it again.
- Dictation is off by default. The microphone is open only while you dictate, and your voice goes only to the server you chose: this PC, or the address you typed.
- The Trending widget asks Google Trends for your country's list, only while it is on a bar.
- 18 languages, Arabic, Persian and Hebrew right to left.

## Linux (KDE Plasma, Wayland)

The same bar runs on KDE Plasma 6 in a Wayland session. It was written and tested on CachyOS. Other desktops are not supported: the bar asks KWin for the windows, their previews and what is behind the glass.

1. Install what the build needs. On Arch or CachyOS:

   ```bash
   sudo pacman -S --needed rustup base-devel clang
   ```

   If Rust is new on this PC, run `rustup default stable` once.
2. Build and install, for your user only, without administrator rights:

   ```bash
   ./scripts/linux/install.sh
   ```

3. Open **Lucent Obsidian** from the applications menu.

Run the script again after a `git pull` to update. `./scripts/linux/install.sh --uninstall` removes the app and keeps your settings, which are in `~/.local/share/lucent-obsidian`.

By default the bar hides when the pointer leaves it: touch the edge of the screen to bring it back, or choose **Always visible** in Settings.

What is different from Windows:

- Plasma's own panel hides while Lucent runs and comes back as it was when Lucent closes. Until then, touch its edge of the screen to see it, or keep it with Settings › Taskbar.
- The Windows key and Alt+Tab stay Plasma's. Lucent's shortcuts are listed in System Settings › Shortcuts, where you can change them.
- The minimize animation is KWin's. There is no « Run as administrator », no memory cleaning, no keyboard lights and no automatic update.
- While a menu is open, the first click elsewhere only closes it.
- The notifications list starts when Lucent starts.
- Lucent Stage is on every screen at once. It needs `qt6-webengine` and `layer-shell-qt`. As a wallpaper it covers the desktop icons while music plays.

## Verify the download

Each release's notes give the SHA-256 hash of the installer. To compare:

```powershell
Get-FileHash .\LucentObsidian_*_x64-setup.exe -Algorithm SHA256
```

## Build from source

Requirements: Windows 10 or 11 x64, Rust stable (MSVC), NSIS 3 for the installer.

```powershell
cargo test --workspace
cargo run --release -p lucent-app
powershell -ExecutionPolicy Bypass -File scripts\build-release.ps1
```

The build goes to `C:\BuildCache\lucent-optimized` (see `.cargo/config.toml`).

On Linux, set `CARGO_TARGET_DIR` to a folder of yours first (the one above is a Windows path), then `cargo test --workspace` and `cargo run --release -p lucent-app`. KWin shows its windows only to an installed program, so use `scripts/linux/install.sh` to try the whole bar. `scripts/linux/gen-icon-font.py` makes the icon font again.

## Antivirus transparency

An unsigned installer is sometimes flagged by one or two antivirus heuristics. These are the sensitive system APIs the app uses, and why:

| API | Why |
|---|---|
| DXGI desktop duplication, `WDA_EXCLUDEFROMCAPTURE` | The glass shows what is behind the bar. Frames stay in memory, never saved or sent. |
| `SetWinEventHook` | Know which window comes to the front, to hide the bar in front of a fullscreen game. |
| `SetWindowsHookEx` (mouse, keyboard) | The window animation on Minimize, the Windows key and Alt+Tab. Keys are never recorded. |
| `SendInput` | Paste a clipboard item, media keys, the Windows key. |
| `AddClipboardFormatListener` | Clipboard history. Copies from password managers are ignored. |

The app never reads or writes another program's memory and injects no code.

## Contributors

Code in Lucent Obsidian came from these people, through pull requests:

[levox00](https://github.com/levox00) · [Torfiy](https://github.com/Torfiy) · [74benet](https://github.com/74benet) · [xzcrpw](https://github.com/xzcrpw) · [Rutra09](https://github.com/Rutra09) · [gomeslxy](https://github.com/gomeslxy) · [QJChen-CN](https://github.com/QJChen-CN) · [enwying](https://github.com/enwying)

## Thanks

To everyone who reported bugs and tested fixes on GitHub:

[antocaffa](https://github.com/antocaffa) · [Danat3](https://github.com/Danat3) · [danielc1304](https://github.com/danielc1304) · [DejaVuDarren](https://github.com/DejaVuDarren) · [dxrksin](https://github.com/dxrksin) · [F1nty-tech](https://github.com/F1nty-tech) · [gethetheh](https://github.com/gethetheh) · [IMMENSE-BUILDER](https://github.com/IMMENSE-BUILDER) · [Itsdawid14](https://github.com/Itsdawid14) · [knmaomao](https://github.com/knmaomao) · [Mete682](https://github.com/Mete682) · [mitoisgrowing](https://github.com/mitoisgrowing) · [ppholl](https://github.com/ppholl) · [SifouByte](https://github.com/SifouByte) · [tideter](https://github.com/tideter) · [TotallyNotSeif](https://github.com/TotallyNotSeif) · [worldwide22](https://github.com/worldwide22) · [xoteqh](https://github.com/xoteqh) · [zoyadzaka](https://github.com/zoyadzaka)

## License

[MIT](LICENSE). See [CREDITS.md](CREDITS.md).
