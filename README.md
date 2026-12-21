# Tidepool

A screenshot utility for GNOME. Capture a region, a window or a whole screen, then save it, upload it to your preferred image hosts, or both, with the image or link copied to your clipboard.

![Tidepool's menu in the top bar opens the History window, then runs the monitor-save workflow: the screen flashes, a notification says the screenshot was saved, and the capture appears in History.](docs/demo.gif)

> **Status:** early development. Region, window, monitor and whole-desktop capture work on GNOME through the desktop portal, with a magnifier for placing a region's corners. Each capture is saved to `~/Pictures/Tidepool` as PNG, JPEG or WebP, named from a template, and copied to the clipboard, or uploaded and its link copied, through a custom HTTP uploader or to S3-compatible storage. A notification shows how each capture went, the main window keeps a history of captures and their links, and a Preferences window sets the save folder, file name, format, notifications, region confirmation, workflows and the uploader list. Hotkeys run workflows through the desktop's global shortcuts, and while they keep Tidepool running, an icon in the top bar runs workflows and opens its windows.

## Planned features

- Region, window, single-monitor and all-monitor capture
- Region selection over a frozen frame, with a magnifier and live size readout
- Local saving with filename templates and PNG, JPEG or WebP output
- Uploads to a prioritized list of hosts with automatic fallback: custom HTTP uploaders (ShareX `.sxcu` compatible) and S3-compatible storage such as AWS S3, Cloudflare R2, Backblaze B2 and MinIO
- Hotkeys that run workflows, such as "select a region, upload it, copy the link"
- Upload history, notifications, a tray icon, and a CLI for scripting

The full scope is in [docs/features.md](docs/features.md), and the reasoning behind the design is in the [decision records](docs/adr/README.md).

## Supported desktops

Tidepool supports GNOME 48 or later, on Wayland. GNOME is the only desktop it's developed and tested on, so KDE Plasma, Sway, Hyprland and other Wayland desktops aren't supported, and neither is X11. It may still start on another desktop that has the same portals. The reasons are in [ADR-0016](docs/adr/0016-gnome-only.md).

## Building from source

You need Rust 1.95 or later, GLib 2.80 or later, GTK 4.18 or later, libadwaita 1.7 or later, the PipeWire development files, libclang (to generate PipeWire's bindings) and `blueprint-compiler`.

On Ubuntu 26.04:

```sh
sudo apt install build-essential pkg-config libgtk-4-dev libadwaita-1-dev libpipewire-0.3-dev libclang-dev blueprint-compiler
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

Then build and run:

```sh
cargo run -p tidepool
```

### Installing

`cargo run` is enough to try Tidepool, but GNOME only shows its notifications once its launcher is installed. Meson installs Tidepool with its launcher and the D-Bus service file that lets notification buttons start it:

```sh
sudo apt install meson ninja-build
meson setup _build --prefix ~/.local
meson install -C _build
```

This puts `tidepool` in `~/.local/bin`, which needs to be on your `PATH`. Ubuntu's default `~/.profile` adds it at login if the folder exists.

### Flatpak

To build and install Tidepool as a Flatpak instead, you need `flatpak` and `flatpak-builder`, with Flathub added:

```sh
sudo apt install flatpak flatpak-builder
flatpak remote-add --user --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak-builder --user --install --install-deps-from=flathub --force-clean \
  _flatpak/app build-aux/flatpak/io.github.jdoiron94.Tidepool.yml
```

The first build downloads the GNOME 50 SDK and Rust, a few gigabytes. Then start Tidepool from the app grid, or from a terminal with `flatpak run io.github.jdoiron94.Tidepool`, followed by any command in [Usage](#usage), such as `flatpak run io.github.jdoiron94.Tidepool capture region`.

The Flatpak can save to your Pictures folder, or to another folder once you choose it in Preferences. Flatpak shares that folder with Tidepool through its document portal, so the config file names it with a path like `/run/user/1000/doc/5434dcf5/Shots`, while Preferences, History and the CLI show the folder's own path. It keeps its config and history in `~/.var/app/io.github.jdoiron94.Tidepool` instead of `~/.config/tidepool` and `~/.local/share/tidepool`. Don't install both it and the Meson build: they share an app ID, so the desktop would mix up their launchers and hotkeys. See [ADR-0015](docs/adr/0015-flatpak-sandbox.md).

The Flatpak build can't download crates itself, so `build-aux/flatpak/cargo-sources.json` lists them. Whenever `Cargo.lock` changes, regenerate it with [flatpak-cargo-generator](https://github.com/flatpak/flatpak-builder-tools/tree/master/cargo), which needs `python3-aiohttp` and `python3-tomlkit`:

```sh
python3 flatpak-cargo-generator.py Cargo.lock -o build-aux/flatpak/cargo-sources.json
```

## Usage

```sh
tidepool capture region    # select an area
tidepool capture window    # a window you pick
tidepool capture monitor   # the monitor under the pointer
tidepool capture desktop   # every monitor, as one image
```

### Region

This shows a frozen frame of every monitor. Drag to select an area: it's captured as soon as you release the mouse button. Press Esc to cancel.

To adjust the selection before capturing it, add `--confirm`, or turn on Confirm Region Selection in Preferences to make that the default. `--no-confirm` overrides Preferences. The selection then stays up after you release the button. Drag inside it to move it, use the arrow keys to move it or Shift+arrow keys to resize it, and hold Ctrl for steps of 10. Press Enter or double-click the selection to capture it.

### Window

On GNOME, this opens the desktop's screen-sharing dialog: pick a window and share it, or close the dialog to cancel. Tidepool reads one frame of the window and stops sharing at once, so GNOME's screen-sharing indicator only shows for a moment. The capture ends at the window's edge: the shadow that apps with their own title bars draw around themselves is trimmed, and rounded corners stay transparent.

### Delay

Add `--delay SECONDS`, up to 60, to any capture to wait first, for example to open a menu.

### Workflows and hotkeys

A workflow is a kind of capture and what to do with it, under a name. Tidepool comes with `region-save`, `region-upload`, `window-save`, `window-upload`, `monitor-save` and `monitor-upload`. Change them or add your own on the Workflows page in Preferences, and run one with `tidepool run`:

```sh
tidepool run region-upload
```

To run them with keys, turn on Run Workflows with Keyboard Shortcuts on the same page. On GNOME, a dialog lists the workflows: click the pencil next to one to choose its keys, then Add. To set or change one workflow's keys later, choose Set Shortcut in its menu, or Set on its page, which shows its keys. GNOME's dialog then comes up again, listing every workflow with its keys. Cancelling it keeps the keys as they were. The one exception is when every workflow already has keys: GNOME then has to forget the workflow's keys before it will ask, so Tidepool warns you first, and cancelling leaves that workflow without keys. The keys can also be changed in Settings › Apps › Tidepool › Global Shortcuts. Tidepool then starts when you log in and keeps running in the background. While it does, its icon in the top bar has a menu that runs any workflow and opens History or Preferences. GNOME shows the icon only with the [AppIndicator extension](https://extensions.gnome.org/extension/615/appindicator-support/), which Ubuntu turns on; see [ADR-0017](docs/adr/0017-tray-icon.md). Quit in the main menu or the icon's menu stops Tidepool, and the hotkeys with it, until you open it again or next log in. GNOME only offers this once Tidepool is installed with its launcher; see [Installing](#installing). It may also ask once more to allow screenshots.

Workflows are kept in `~/.config/tidepool/config.toml`:

```toml
[general]
hotkeys = true                 # default false

[[workflows]]
name = "menu-upload"
mode = "region"                # region, window, monitor or desktop
delay = 3                      # seconds, up to 60; default 0
confirm = true                 # region only; default as in [general]
steps = ["save", "upload", "copy-link", "notify"]
```

| Step | Does |
| --- | --- |
| `save` | Saves the image to the save folder. Without it, the image is only kept in the history. |
| `copy-image` | Copies the image. |
| `upload` | Uploads the image. |
| `copy-link` | Copies the upload's link, or the image if the upload fails. Can't be combined with `copy-image`. |
| `notify` | Shows a notification. Without it, only problems show one. |

Steps always run in this order, whatever order they're listed in. A file without workflows has the ones Tidepool comes with; `workflows = []` means none. See [ADR-0014](docs/adr/0014-workflows-and-hotkeys.md).

### Uploading

Add `--upload` to any capture, as in `tidepool capture region --upload`, to upload it as well and copy its link instead of the image. Uploaders are set up in Preferences, where they can be added, edited, turned on and off, reordered and removed, and where their secrets are stored. They're kept in `~/.config/tidepool/config.toml`; see [Setting up uploaders](docs/uploaders.md). A ShareX custom uploader can be imported from Preferences or with `tidepool uploader import FILE.sxcu`. They're tried in order until one succeeds. If all of them fail, the image is copied instead, and the notification offers to retry. Secrets such as API keys go in the system keyring, not the config file:

```sh
tidepool secret set my-host     # prompts for the secret without showing it
tidepool secret remove my-host
```

### Notifications

A notification shows each finished capture. Click it to open the image, or the link if the capture was uploaded. Its button depends on how the capture went:

- **Saved:** Show in Files shows the image in your file manager.
- **Uploaded:** Copy Link copies the link again.
- **Upload failed:** Retry uploads the saved image again and copies its link.

If the image couldn't be copied, a Copy Image button copies it.

The buttons still work after Tidepool has exited: clicking one starts it again. Notifications can be turned off in Preferences. Add `--no-notify` to a capture to skip its notification, or `--notify` to show one whatever Preferences say. On GNOME, notifications only appear once Tidepool is installed with its launcher; see [Installing](#installing).

### History

Run `tidepool` with no command to open the history: every capture, newest first, with a thumbnail and its link if it was uploaded. Each capture's copy button copies its link, or the image if it has no link. Its menu can also open the image or the link, show the file, upload it, delete its upload and remove it from the history. Clear History in the main menu removes every capture. Removing captures from the history leaves their files and uploads alone, except for a capture whose workflow didn't save it: its image is only kept with the history, so it's deleted too, after Tidepool asks.

How an upload is deleted depends on its uploader. An S3 upload is deleted with the uploader's credentials, after Tidepool asks. An HTTP host's deletion link, if the upload's response gave one, opens in your browser. An upload has to be deleted before the capture can be uploaded again, so Tidepool never loses track of one.

The history is kept in `~/.local/share/tidepool/history.sqlite`, and the images that weren't saved in `captures` next to it. See [ADR-0013](docs/adr/0013-capture-history.md).

### Every mode

The capture is copied to the clipboard and saved to `~/Pictures/Tidepool`, or the folder chosen in Preferences, and the saved path is printed. It's saved as a PNG named like `Tidepool_2026-12-02_09-01-43.png` unless Preferences say otherwise; see [File names and formats](#file-names-and-formats). The clipboard always gets a PNG. On GNOME, apps can only copy while one of their windows has focus, so window, monitor and desktop captures briefly open a one-pixel window to copy through. Wayland apps serve what they copy themselves, so Tidepool keeps running in the background until something else is copied.

### Preferences

Run `tidepool` with no command to open its window, then choose Preferences from the main menu or press Ctrl+,. Every setting is kept in `~/.config/tidepool/config.toml`, so the file can still be edited by hand: Preferences keeps its comments and layout, and picks up changes made to it while open ([ADR-0011](docs/adr/0011-settings-window-edits-config-file.md)). Captures read the settings each time, so changes apply to the next capture. The general settings look like this in the file, and each one can be left out:

```toml
[general]
save_folder = "~/Pictures/Screenshots"   # an absolute path, or one starting with ~/; default ~/Pictures/Tidepool
file_name = "Tidepool_{date}_{time}"     # without the extension; see below
format = "png"                           # png, jpeg or webp; default png
quality = 90                             # 1 to 100, for jpeg and webp; default 90
notifications = true                     # default true
confirm_region = false                   # default false
```

### File names and formats

Captures are named from a template, set in Preferences or as `file_name` in the config file. Placeholders go in braces:

| Placeholder | Gives |
| --- | --- |
| `{date}` | The date, such as `2026-12-02` |
| `{time}` | The time, such as `09-01-43` |
| `{year}`, `{month}`, `{day}` | Parts of the date: `2026`, `12`, `02` |
| `{hour}`, `{minute}`, `{second}` | Parts of the time, in 24-hour form: `09`, `01`, `43` |
| `{mode}` | `region`, `window`, `monitor` or `desktop` |
| `{width}`, `{height}` | The capture's size in pixels |
| `{random}` | Ten random letters and digits, such as `h1n8khhdvc` |

The extension comes from the format. A name that's taken gets ` (2)`, ` (3)` and so on, so nothing is overwritten. Names can't contain `/` or start with `.`, and a backslash makes a brace literal: `\{` in Preferences, or `\\{` between double quotes in the config file. Uploads use the saved file's name, so `{random}` keeps upload links from being guessed, for example with an S3 uploader's `key = "{filename}"`.

PNG is lossless. JPEG and WebP make smaller files at the quality chosen, from 1 to 100. The default, 90, suits most screenshots, and lower values trade detail for size. JPEG has no transparency, so transparent pixels become white. A capture larger than 16,383 pixels on a side can't be WebP and is saved as PNG instead. Saved files carry no metadata. See [ADR-0012](docs/adr/0012-file-name-templates-and-formats.md).

### Running in the background

Running `tidepool` again while it's already running forwards the command to the running instance. To run captures with keys, see [Workflows and hotkeys](#workflows-and-hotkeys).

## License

Tidepool is free software, licensed under the [GNU General Public License v3.0 or later](LICENSE).

The shell in the app icon is "Spiral shell" from [Fluent Emoji](https://github.com/microsoft/fluentui-emoji), copyright Microsoft Corporation, under the [MIT License](data/icons/fluent-emoji-LICENSE). Builds install that licence to `share/licenses/io.github.jdoiron94.Tidepool`.
