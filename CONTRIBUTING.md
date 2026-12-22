# Contributing to PinSnip

Thanks for wanting to help. PinSnip is a small hobby project, so the rules are short.

## Before you start

- **Bug or small fix:** open a pull request directly.
- **New feature or a change in behaviour:** open an issue first, so we can agree on it before you write code.

## What PinSnip is meant to stay

- One small exe. No installer, no runtime, no framework.
- Private. Snips live only in memory, and the only thing saved is the hotkey, in the registry.
- No new dependencies. The app uses [`windows-sys`](https://crates.io/crates/windows-sys) and nothing else.
- Light. A change that makes the exe or the memory use clearly bigger needs a good reason.

## Build and test

You need [Rust](https://rustup.rs) with the MSVC toolchain and the Windows 10/11 SDK, which ships with the Visual Studio Build Tools.

```powershell
cargo build --release
cargo test
```

The tests cover the maths, not the windows. So also try your change by hand:

- snip a region, then move and resize the snip
- copy it and paste it into another app
- unpin, pin again, and close it
- open the tray menu and change the hotkey

## Pull requests

- One change per pull request.
- Match the style of the code around your change. `src/main.rs` is the whole app.
- Say what you tested by hand.
- If the exe size changed, say by how much.

By contributing you agree that your work is released under the [MIT license](LICENSE).
