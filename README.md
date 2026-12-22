<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/pinsnip-logo-dark.png">
    <img src="assets/pinsnip-logo.png" alt="PinSnip" width="420">
  </picture>
</p>

<p align="center">
  <b>Snip any part of your screen and pin it on top as a floating window.</b><br>
  Tiny, fast, and nothing ever touches your disk.
</p>

<p align="center">
  <img alt="Windows 11" src="https://img.shields.io/badge/Windows-11-0A80F5?logo=windows11&logoColor=white">
  <img alt="Rust" src="https://img.shields.io/badge/Rust-2024-2E2E2E?logo=rust&logoColor=white">
  <img alt="Size" src="https://img.shields.io/badge/exe-27%20KB-0A80F5">
  <img alt="Memory" src="https://img.shields.io/badge/idle%20RAM-~0.1%20MB-0A80F5">
  <a href="LICENSE"><img alt="MIT License" src="https://img.shields.io/badge/license-MIT-2E2E2E"></a>
</p>

---

## What it does

Press **Ctrl+Shift+S**, drag a box, and that part of the screen stays in front of you as its own window. Keep a reference, a stat, a recipe or a chat message in view while you work or play, then close it when you are done.

## Why I built it

I made PinSnip for theorycrafting in Old School RuneScape and World of Warcraft. The numbers I needed were always sitting in another tab: a drop table, a few stats, part of a guide. It was too much to remember, but not enough to give up half my screen to a split view. So I kept Alt+Tabbing out and back in, over and over.

PinSnip fixes exactly that. Snip the part you need, and it stays on top of the game right where you can see it.

## Features

- **Instant capture.** The screen freezes and dims the moment you press the hotkey, so you snip exactly what was there, even if it moves.
- **Pin on top.** Snips stay above every other window. Unpin with one click.
- **Copy to clipboard.** Paste the snip into Discord, Paint, Word or anything else.
- **Move and resize.** Drag anywhere to move, drag an edge to resize. The image keeps its shape.
- **Alt+Tab ready.** Every snip shows up in Alt+Tab and the taskbar.
- **Private by design.** Snips live only in memory. Closing a snip deletes it for good.
- **Lightweight.** One 27 KB exe and about 0.1 MB of RAM while idle. No installer, no runtime, no framework.

## Controls

| Action | How |
| --- | --- |
| Start a snip | <kbd>Ctrl</kbd> + <kbd>Shift</kbd> + <kbd>S</kbd>, or left-click the tray icon |
| Cancel a snip | <kbd>Esc</kbd> or right-click |
| Move a snip | Drag anywhere on it |
| Resize a snip | Drag any edge or corner |
| Copy / Pin / Close | Hover the snip, use the buttons in its top-right corner |
| Close the active snip | <kbd>Alt</kbd> + <kbd>F4</kbd> |
| Change the hotkey | Right-click the tray icon, then **Change hotkey** |
| Quit PinSnip | Right-click the tray icon, then **Quit** |

## Download

Grab `PinSnip.exe` from the [latest release](https://github.com/M41G/PinSnip/releases/latest) and run it. No installer and nothing else to install. Windows 11, 64-bit.

The exe is not code-signed, so the first launch may show **Windows protected your PC**. Click **More info**, then **Run anyway**.

PinSnip runs in the system tray. To start it with Windows, put a shortcut to `pinsnip.exe` in the folder that opens with <kbd>Win</kbd> + <kbd>R</kbd> → `shell:startup`.

## Build from source

Requires [Rust](https://rustup.rs) (MSVC toolchain) and the Windows 10/11 SDK, which ships with the Visual Studio Build Tools.

```powershell
git clone https://github.com/M41G/PinSnip.git
cd PinSnip
cargo build --release
.\target\release\pinsnip.exe
```

## Configuration

To change the hotkey, right-click the tray icon, choose **Change hotkey**, and press the new shortcut. It needs <kbd>Ctrl</kbd>, <kbd>Alt</kbd> or <kbd>Win</kbd> with a key, or an F-key on its own. If another app already owns the shortcut, PinSnip says so and keeps the old one.

The choice is saved in the registry under `HKEY_CURRENT_USER\Software\PinSnip`. While PinSnip is running it owns that shortcut in every app.

## How it works

PinSnip is a single Rust file on raw Win32 and GDI through [`windows-sys`](https://crates.io/crates/windows-sys), with no UI framework.

- One `BitBlt` copies the whole desktop, all monitors, into memory when you press the hotkey.
- Your selection is cropped into its own bitmap, and the full-screen copy is freed right away.
- Each snip is a borderless window with rounded corners and a soft shadow drawn by PinSnip itself. Only the ring of shadow you can see exists, as four thin strips around the snip, so a large snip costs little more memory than its own picture.
- Closing a snip frees its bitmap. Nothing is written to disk at any point.

## Project layout

```
src/main.rs        the whole app
build.rs           embeds the app icon into the exe
assets/            logo, icon sources (SVG) and pinsnip.ico
```

To rebuild the icon after editing the SVGs, run `assets\build-icon.ps1` (uses Microsoft Edge to render), then `node assets/shrink-icon.js` to compress it.

## Status

PinSnip is feature-complete. It does what I built it for, so I am not planning new features. Bugs still get fixed: [open an issue](https://github.com/M41G/PinSnip/issues/new/choose) if something breaks.

## License

[MIT](LICENSE) © M41G
