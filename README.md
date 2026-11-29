# cpah-rs

Cyberpunk 2077 Breach Protocol Auto Hacker (**CPAH**) rewritten in Rust + [Slint](https://slint.dev/).

## Overview

[CPAH](https://gitlab.com/jkchen2/cpah) is a good and simple Cyberpunk 2077 Breach Protocol hacking minigame solver; however, it stopped working after the **2.x** game update, and takes a lot of space because of the Python runtime and PyInstaller, considering how simple it is. `cpah-rs` is a native Rust rewrite of CPAH targeting **Windows** and **Linux (Wayland)**, updated for **Cyberpunk 2077 2.x** compatibility:

- **Native OS backends**: Zero Python runtime dependency and no AutoHotkey dependency, with platform-native capture, input, and global hotkeys for Windows and Linux Wayland.
- **Native UI**: Built with Slint 1.19 (`renderer-software`) using the unified `CyberTheme`, covering the main Breach Protocol window, 4-tab configuration dialog (`Interface`, `Detection`, `Autohack`, `Advanced`), and themed dialogs.
- **Native capture, input & hotkeys**:
  - **Windows** (`windows-sys`): Win32 GDI screen capture (`BitBlt` / `GetDIBits`), scancode + extended-key `SendInput` automation, and `RegisterHotKey` global hotkeys.
  - **Linux Wayland (Experimental)** (`ashpd` + `pipewire` + `evdev`/`uinput`): XDG Desktop ScreenCast Portal capture with persistent `screencast_restore_token` over `pipewire`, `/dev/input/event*` global hotkey listener via `evdev`, and virtual keyboard/pointer input via `uinput`.
  - **Configurable global abort hotkey**: Press `F11` (configurable in `Interface` settings via `abort_autohack_hotkey`) to immediately abort an active autohack at any time.
- **Pure-Rust Computer Vision & Solver**: Embedded language/template assets across 12 game languages, zero-mean normalized cross-correlation template matching (`image` + `rayon`), Cyberpunk 2077 2.x panel-outline detection, updated daemon priorities (`BASIC DATAMINE`, `ADVANCED DATAMINE`, `EXPERT DATAMINE`), and 40 ms minimum key-hold timing.
- **Compact native binary**: Built with Rust (`edition = "2024"`) with LTO and size optimization enabled in release builds. Windows release build goes from 95.7 MiB (original Python-based version 1.1.4) to 10.8 MiB.

## Screenshots

### Main Window (Solved 5×5 Matrix)

![CPAH Main Window Solved](docs/screenshots/main_solved.png)

### Settings Window (Autohack Tab)

![CPAH Settings Autohack Tab](docs/screenshots/settings_autohack.png)

## Build & Run

Make sure the [Rust toolchain](https://www.rust-lang.org/learn/get-started) (`rustc` and `cargo`) is installed.

- **Build**:

  ```sh
  cargo build
  ```

- **Run**:

  ```sh
  cargo run
  ```

- **Release Build (native)**:

  ```sh
  cargo build --release
  ```

- **Windows GNU Cross-Compilation (from Linux)**:

  ```sh
  cargo build --release --target=x86_64-pc-windows-gnu
  ```

- **Live Preview (UI development)**:

  ```sh
  SLINT_LIVE_PREVIEW=1 cargo run --features slint/live-preview
  ```

- **Offline UI Preview Rendering**:
  ```sh
  cargo run --bin render_previews
  ```
  (Use `--offline` when building/rendering without network access: `cargo run --offline --bin render_previews`.)

## Linux Wayland Setup

On Linux Wayland, global hotkeys (`evdev`) and input automation (`uinput`) require read/write access to `/dev/input/event*` and `/dev/uinput`:

1. Add your user to the `input` group (then log out and back in):
   ```sh
   sudo usermod -aG input "$USER"
   ```
2. Add a udev rule (for example `/etc/udev/rules.d/99-uinput.rules`) granting the `input` group access to `/dev/uinput`, if the `input` group doesn't have write access to it:
   ```udev
   KERNEL=="uinput", GROUP="input", MODE="0660"
   ```
3. Reload udev rules:
   ```sh
   sudo udevadm control --reload-rules && sudo udevadm trigger
   ```

On first screen capture under Wayland, the XDG Desktop Portal ScreenCast dialog will ask you to choose the monitor or game window; `cpah-rs` persists the resulting `screencast_restore_token` in `config.json` to skip the prompt on subsequent runs.
