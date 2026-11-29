# Agent Instructions

`cpah-rs` is a Rust + [Slint](https://slint.dev) (v1.19) rewrite of the Cyberpunk 2077 Breach Protocol Auto Hacker (CPAH).
This file may lag behind the code; where they disagree, trust the code and update this file.

## Project UI & Architecture

- **Slint 1.19** (`slint` & `slint-build` `1.19.0` with `renderer-software`), compiled from the project root via `build.rs` (`slint_build::compile(".")`).
- **Unified Theme**: `ui/theme.slint` defines `CyberTheme` (colors, typography using embedded `Rajdhani` fonts from `ui/assets/`). All windows and widgets should consume `CyberTheme`.
- **UI Entry & Windows**:
  - `ui/app-window.slint`: Root export module re-exporting `CyberTheme`, `MainWindow`, `ConfigurationWindow`, `MessageDialogWindow`, and shared data structs.
  - `ui/main-window.slint`: Fixed-layout main application window (`MainWindow`).
  - `ui/settings-window.slint`: Multi-tab configuration dialog (`ConfigurationWindow`: Interface, Detection, Autohack, Advanced).
- **UI Components (`ui/components/`)**:
  - `cyber-button.slint`, `matrix-panel.slint`, `buffer-panel.slint`, `sequences-panel.slint` (main window panels & controls)
  - `settings-widgets.slint` (settings tabs, group boxes, toggles, inputs, and controls)
  - `message-dialog.slint` (`MessageDialogWindow` for warning, critical, and info dialogs)
- **Rust Binaries & Platform Backends (`src/`)**:
  - `src/main.rs`: Main `cpah-rs` application binary (wires Slint UI, CV/solver pipeline, `HotkeyService`, and immediate `abort_flag` on `HotkeyAction::AbortAutohack` — default `F11`).
  - `src/bin/render_previews.rs`: Headless software-renderer preview generator (`render_previews`) that outputs PNG renders of UI states without requiring a display server.
  - `src/platform/mod.rs`: Shared hotkey parsing, `HotkeyAction`, `sleep_interruptible`, and OS module dispatch.
  - `src/platform/windows.rs`: Win32 backend via `windows-sys` (GDI capture, scancode `SendInput`, `RegisterHotKey`).
  - `src/platform/linux.rs`: Linux Wayland backend via `ashpd` ScreenCast Portal + `pipewire` capture and `evdev`/`uinput` hotkeys & virtual input (requires `input` group membership and `/dev/uinput` udev rule `KERNEL=="uinput", GROUP="input", MODE="0660"`).
  - `src/config.rs`: Config schema v8 (`abort_autohack_hotkey` defaulting to `["f11"]`, `screencast_restore_token`).

## Build and Run

```sh
cargo build
cargo run
cargo build --release --target=x86_64-pc-windows-gnu
```

## Live Preview

While iterating on the UI, build and run the application with live preview.
It compiles much faster because `.slint` files aren't compiled to native code:

```sh
SLINT_LIVE_PREVIEW=1 cargo run --features slint/live-preview
```

Use the same environment variable and feature with `cargo build` and `cargo check`.

The running application reloads `.slint` files when saved without rebuilding or restarting, keeping Rust-set properties and models in place.
Rebuild when renaming a property or callback used by Rust code.
Use live preview only during development, and keep it out of permanent build files.

## Working on the UI

- **Offline screenshot verification**: Render and inspect all UI states headlessly via:
  ```sh
  cargo run --offline --bin render_previews
  ```
- **Syntax & formatting checks** (when Slint CLI tools are installed):
  - Check `.slint` changes without a full build: `slint-viewer --check .`
  - Format changed `.slint` files: `slint-lsp format -i <file>`
- Look at rendered output (via `render_previews`, the Slint plugin's preview, or a live-preview screenshot) before calling UI work done.
- When the UI changes visibly, update the screenshots in `docs/screenshots/` referenced by `README.md`.
