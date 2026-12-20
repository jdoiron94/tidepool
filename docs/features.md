# Tidepool feature scope

Tidepool is a GUI screenshot utility for GNOME. This file lists what v1 includes and what is deliberately left out. The reasoning behind each choice is in [the decision records](adr/README.md).

## Supported desktops

GNOME 48 or later, on Wayland only ([ADR-0016](adr/0016-gnome-only.md)). It's the only desktop Tidepool is developed and tested on. Captures go through xdg-desktop-portal.

## v1 features

### Capture

- Capture modes: region, window, single monitor, all monitors
- Region selection over a frozen frame, with a magnifier and live size readout ([ADR-0004](adr/0004-frozen-frame-region-selection.md)). By default the selection is captured when the mouse button is released; optionally it stays up to be moved, resized and nudged with the arrow keys until Enter is pressed
- Delay timer
- Window capture goes through GNOME's window picker

### Preview window

- Shown after a capture when the workflow includes it
- Actions: Save, Upload, Copy, Discard
- No editing tools ([ADR-0005](adr/0005-no-editing-or-image-tools.md))

### Saving

- Output folder and file name templates, such as `Tidepool_{date}_{time}` or `{mode}_{random}` ([ADR-0012](adr/0012-file-name-templates-and-formats.md))
- PNG, JPEG or WebP, with a quality setting for lossy formats
- Metadata stripped on save
- Image copied to the clipboard after saving

### Uploads

See [ADR-0006](adr/0006-upload-fallback-chain.md).

- Prioritized list of providers; if one fails, the next is tried
- Per-provider timeout and retry count
- Uploaded URL copied to the clipboard
- Launch providers: custom HTTP uploader (with ShareX `.sxcu` import), S3-compatible storage
- Imgur through the custom HTTP uploader, for users who already have a client ID (Imgur no longer registers API apps)
- Planned after launch: Catbox, SFTP
- Credentials stored in the system keyring, never in the config file
- Deletion links saved so uploads can be removed later, and S3 uploads deleted from the history

### Hotkeys and workflows

See [ADR-0003](adr/0003-hotkeys-run-workflows.md) and [ADR-0014](adr/0014-workflows-and-hotkeys.md).

- Each hotkey runs a workflow: a capture mode followed by after-capture steps (preview, save, upload, copy, notify)
- Global hotkeys through the GlobalShortcuts portal
- A CLI command to run any workflow from scripts

### Preferences

See [ADR-0011](adr/0011-settings-window-edits-config-file.md).

- Save folder, file name, format and quality, notifications and region confirmation
- Workflow list: add, edit and remove, turn hotkeys on and off, and see and set each workflow's keys
- Uploader list: turn on and off, reorder, remove, import `.sxcu` files, store secrets
- Forms to add and edit HTTP and S3 uploaders
- Every setting kept in the config file, which stays editable by hand

### History and integration

- History window: thumbnails, copy again, open, upload again, delete the remote copy ([ADR-0013](adr/0013-capture-history.md))
- Desktop notifications with actions (Copy URL, Open, Delete)
- Tray icon while hotkeys keep Tidepool running, with a menu that runs workflows and opens History and Preferences. GNOME shows it through the AppIndicator extension ([ADR-0017](adr/0017-tray-icon.md))
- CLI and D-Bus interface for scripting ([ADR-0002](adr/0002-resident-service-cli-dbus.md))

### Project quality

- Automated tests for capture backends and upload providers, with providers tested against a mock HTTP server
- CI that lints, tests and builds the Flatpak on every pull request
- Distribution through Flathub and the AUR
- README with a demo GIF

## Out of scope

- Image editing: annotations, redaction, cropping, undo/redo
- OCR, QR and barcode decoding, color picker
- Beautify effects: padding, backgrounds, shadows, rounded corners
- Auto-redaction suggestions
- Screen recording and GIFs
- Scrolling capture
- Snapping the selection to window edges, since GNOME doesn't tell apps where windows are
- Including the cursor in captures, since GNOME's Screenshot portal always leaves it out
- Desktops other than GNOME, such as KDE Plasma, Sway and Hyprland, and X11 ([ADR-0016](adr/0016-gnome-only.md))
