# Architecture decision records

Each record captures one decision: the context that forced it, what was decided, and what follows from it. Records use Michael Nygard's format (Context, Decision, Consequences).

A record's status is Proposed, Accepted or Superseded. Accepted records are not rewritten; a change of mind gets a new record that supersedes the old one.

| ADR | Decision | Status |
| --- | --- | --- |
| [0001](0001-wayland-only-capture-backends.md) | Wayland only, with a capture backend per compositor family | Superseded by [0016](0016-gnome-only.md) |
| [0002](0002-resident-service-cli-dbus.md) | Resident background service controlled by CLI and D-Bus | Accepted |
| [0003](0003-hotkeys-run-workflows.md) | Hotkeys run user-defined workflows | Accepted |
| [0004](0004-frozen-frame-region-selection.md) | Region selection over a frozen frame | Accepted |
| [0005](0005-no-editing-or-image-tools.md) | No image editing or extra image tools | Accepted |
| [0006](0006-upload-fallback-chain.md) | Uploads use a prioritized fallback chain | Accepted |
| [0007](0007-rust-gtk4-libadwaita.md) | Rust with GTK4 and libadwaita | Accepted |
| [0008](0008-license-gpl-3-or-later.md) | License under GPL-3.0-or-later | Accepted |
| [0009](0009-clipboard-writes-need-focus.md) | Copy to the clipboard only while a Tidepool window has focus | Accepted |
| [0010](0010-own-wayland-clipboard-source.md) | Set the clipboard through Tidepool's own Wayland data source | Accepted |
| [0011](0011-settings-window-edits-config-file.md) | The settings window edits the config file in place | Accepted |
| [0012](0012-file-name-templates-and-formats.md) | Captures are named from a template and saved as PNG, JPEG or WebP | Accepted |
| [0013](0013-capture-history.md) | Captures are kept in a SQLite history, shown in the main window | Accepted |
| [0014](0014-workflows-and-hotkeys.md) | Workflows live in the config file, and hotkeys go through the GlobalShortcuts portal | Accepted |
| [0015](0015-flatpak-sandbox.md) | The Flatpak asks for Wayland, the GPU, the network and the Pictures folder | Accepted |
| [0016](0016-gnome-only.md) | Support GNOME only, capturing through the portals | Accepted |
| [0017](0017-tray-icon.md) | A tray icon while hotkeys keep Tidepool running | Accepted |
