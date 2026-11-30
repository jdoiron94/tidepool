# Tidepool

A screenshot utility for Wayland desktops. Capture a region, a window or a whole screen, then save it, upload it to your preferred image hosts, or both, with the image or link copied to your clipboard.

> **Status:** early development. Region, monitor and whole-desktop capture work on GNOME through the desktop portal: each capture is copied to the clipboard and saved to `~/Pictures/Tidepool`. Window capture, uploads, settings and hotkeys aren't built yet.

## Planned features

- Region, window, single-monitor and all-monitor capture
- Region selection over a frozen frame, with a magnifier and live size readout
- Local saving with filename templates and PNG, JPEG or WebP output
- Uploads to a prioritized list of hosts with automatic fallback: custom HTTP uploaders (ShareX `.sxcu` compatible), S3-compatible storage and Imgur
- Hotkeys that run workflows, such as "select a region, upload it, copy the link"
- Upload history, notifications, a tray icon, and a CLI and D-Bus interface for scripting

The full scope is in [docs/features.md](docs/features.md), and the reasoning behind the design is in the [decision records](docs/adr/README.md).

## Supported desktops

Tidepool is Wayland only. It targets GNOME, KDE Plasma, Sway and Hyprland.

## Building from source

You need Rust 1.92 or later, GLib 2.80 or later, GTK 4.18 or later, libadwaita 1.7 or later, and `blueprint-compiler`.

On Ubuntu 26.04:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev blueprint-compiler
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Then build and run:

```sh
cargo run -p tidepool
```

## Usage

```sh
tidepool capture region    # select an area
tidepool capture monitor   # the monitor under the pointer
tidepool capture desktop   # every monitor, as one image
```

### Region

This shows a frozen frame of every monitor. Drag to select an area: it's captured as soon as you release the mouse button. Press Esc to cancel.

To adjust the selection before capturing it, add `--confirm`. The selection then stays up after you release the button. Drag inside it to move it, use the arrow keys to move it or Shift+arrow keys to resize it, and hold Ctrl for steps of 10. Press Enter or double-click the selection to capture it.

### Every mode

The capture is copied to the clipboard and saved to `~/Pictures/Tidepool`, and the saved path is printed. On GNOME, apps can only copy while one of their windows has focus, so monitor and desktop captures briefly open a one-pixel window to copy through. Wayland apps serve what they copy themselves, so Tidepool keeps running in the background until something else is copied.

Running `tidepool` again while it's already running forwards the command to the running instance. To bind a capture to a key on GNOME, add a custom shortcut in Settings › Keyboard › View and Customize Shortcuts that runs, for example, `tidepool capture region`.

## License

Tidepool is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
