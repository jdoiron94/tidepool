# Tidepool feature scope

Tidepool is a GUI screenshot utility for Wayland desktops. This file lists what v1 includes and what is deliberately left out. The reasoning behind each choice is in [the decision records](adr/README.md).

## Supported desktops

- GNOME (primary development and test target)
- KDE Plasma
- wlroots-based compositors (Sway, Hyprland)

Wayland only, no X11 ([ADR-0001](adr/0001-wayland-only-capture-backends.md)).

## v1 features

### Capture

- Capture modes: region, window, single monitor, all monitors
- Region selection over a frozen frame, with a magnifier and live size readout ([ADR-0004](adr/0004-frozen-frame-region-selection.md)). By default the selection is captured when the mouse button is released; optionally it stays up to be moved, resized and nudged with the arrow keys until Enter is pressed
- Snap the selection to window edges where the compositor shares window positions (Sway, Hyprland)
- Repeat the last region
- Delay timer
- Option to include or hide the cursor
- On GNOME and KDE, window capture goes through the system window picker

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
- Global hotkeys through the GlobalShortcuts portal where the desktop provides it
- CLI commands to bind in the compositor config everywhere else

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
- Tray icon
- CLI and D-Bus interface for scripting ([ADR-0002](adr/0002-resident-service-cli-dbus.md))

### Project quality

- Automated tests for capture backends and upload providers, with providers tested against a mock HTTP server
- CI that lints, tests and builds the Flatpak on every pull request
- Distribution through Flathub and the AUR
- README with a demo GIF and a compositor support matrix

## Out of scope

- Image editing: annotations, redaction, cropping, undo/redo
- OCR, QR and barcode decoding, color picker
- Beautify effects: padding, backgrounds, shadows, rounded corners
- Auto-redaction suggestions
- Screen recording and GIFs
- Scrolling capture
- X11
