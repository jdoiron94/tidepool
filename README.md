# Tidepool

A screenshot utility for Wayland desktops. Capture a region, a window or a whole screen, then save it, upload it to your preferred image hosts, or both, with the image or link copied to your clipboard.

> **Status:** early development. The app currently opens an empty window.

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

You need Rust 1.92 or later, GTK 4.18 or later, libadwaita 1.7 or later, and `blueprint-compiler`.

On Ubuntu 26.04:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev blueprint-compiler
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Then build and run:

```sh
cargo run -p tidepool
```

## License

Tidepool is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).
