# 15. The Flatpak asks for Wayland, the GPU, the network and the Pictures folder

- Status: Accepted
- Date: 2026-12-19

## Context

[ADR-0007](0007-rust-gtk4-libadwaita.md) chose to ship Tidepool as a Flatpak, built by Meson on the GNOME 50 runtime with the Rust SDK extension and crates vendored by `flatpak-cargo-generator`, and to build it in CI on every pull request. What the sandbox lets Tidepool do is set by the manifest's permissions, which Flathub reviews and which software centres show to users.

Most of what Tidepool needs from the desktop already goes through portals, which need no permission: captures through Screenshot and ScreenCast ([ADR-0001](0001-wayland-only-capture-backends.md)), hotkeys and starting at login through GlobalShortcuts and Background ([ADR-0014](0014-workflows-and-hotkeys.md)), secrets through Secret ([ADR-0006](0006-upload-fallback-chain.md)), opening files and links through OpenURI, notifications, and choosing files and folders. The config file and the history follow `XDG_CONFIG_HOME` and `XDG_DATA_HOME`, which Flatpak points into the app's own folder. The clipboard goes through Tidepool's own Wayland data source ([ADR-0010](0010-own-wayland-clipboard-source.md)).

That leaves the Wayland socket, the network for uploads, and the folder captures are saved to: `~/Pictures/Tidepool` by default, or any folder chosen in Preferences. A folder the app can't reach is shared with it through the document portal once it's chosen, under a path like `/run/user/1000/doc/5434dcf5/Shots`. GNOME's Screenshot portal also writes each capture to `~/Pictures/Screenshot.png` for Tidepool to read and remove. An app that can't reach that file gets it through the document portal too, allowed to read and delete it.

Inside Flatpak, a command run while Tidepool is already running is forwarded to it as usual ([ADR-0002](0002-resident-service-cli-dbus.md)), but Flatpak's D-Bus proxy blocks the running instance's calls back to the forwarding process. Those calls carry everything the command prints, so only its exit status arrived.

## Decision

- **The manifest is `build-aux/flatpak/io.github.jdoiron94.Tidepool.yml`.** It builds the checkout it sits in with Meson, so the Flatpak installs the same launcher, D-Bus service file and metainfo as a native install. The crates come from `build-aux/flatpak/cargo-sources.json`, which is generated from `Cargo.lock` and committed beside it.
- **The permissions are:**
  - `--socket=wayland`, with no X11 fallback, since Tidepool is Wayland only (ADR-0001)
  - `--device=dri`, so GTK draws with the GPU
  - `--share=network`, for uploads
  - `--filesystem=xdg-pictures`, for the default save folder, other folders in Pictures under the paths the user knows, and the Screenshot portal's file
  - Update 2026-12-20: `--talk-name=org.kde.StatusNotifierWatcher`, to show the tray icon ([ADR-0017](0017-tray-icon.md))
- **No other files, and no D-Bus names beyond the app's own.** Everything else goes through portals. A save folder outside Pictures can still be chosen in Preferences: the file chooser portal shares it with Tidepool for good, and Tidepool saves to it under its document portal path.
  - Update 2026-12-20: apart from the tray's watcher, which Tidepool only talks to ([ADR-0017](0017-tray-icon.md)).
- **Each Tidepool process in a Flatpak owns a D-Bus name under the app ID**, `io.github.jdoiron94.Tidepool.CommandLine.` followed by its connection's unique name, so the proxy lets the running instance answer a command it forwarded.
- **The Flatpak keeps its own config and history**, in `~/.var/app/io.github.jdoiron94.Tidepool`, apart from a native install's.
- **Commands for a compositor's config start the Flatpak through `flatpak run io.github.jdoiron94.Tidepool`**, since its `tidepool` isn't on the host's `PATH`. Tidepool knows it's in a Flatpak from `/.flatpak-info`.
- **CI builds the Flatpak on every push and pull request**, with the Flathub infrastructure's GNOME 50 image and `flatpak-builder` action.

## Options considered

- **`--filesystem=home` or `host`.** Any save folder would work with a path the user recognises, but Tidepool would be able to read every file the user has, for a feature most people never change.
- **Only `xdg-pictures/Tidepool:create`.** Narrower, and the Screenshot portal's file would still be read and removed through the document portal. But any other folder in Pictures would also show and print as a document portal path, and every desktop capture would go through the document portal's file system.
- **Sharing the config with a native install through `--filesystem=xdg-config/tidepool`.** Convenient for someone switching, but it's unusual for a Flatpak, reviewers question it, and the two could disagree about paths, such as a save folder the Flatpak can't reach.
- **Building with Cargo alone (`buildsystem: simple`).** Fewer moving parts, but the manifest would have to install the launcher, D-Bus service file and metainfo itself, duplicating what Meson does (ADR-0007).
- **Letting the build download crates (`--share=network` while building).** No generated file to keep up to date, but Flathub doesn't allow it, and builds would depend on crates.io being reachable.

## Consequences

- `cargo-sources.json` has to be regenerated whenever `Cargo.lock` changes. If it isn't, the Flatpak build in CI fails because a crate is missing.
- The Flatpak and a native install share an app ID, so installing both mixes up their launchers, D-Bus activation, hotkeys and start-at-login entry. Use one or the other.
- On Sway, the Flatpak can only capture through the portal (ADR-0007's update of 2026-11-29). Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), where the Flatpak and a native build both capture through the portal.
- A save folder outside Pictures shows in Preferences, and is printed, as its document portal path rather than the path the user chose. The document portal can give the real path back (`GetHostPaths`) for showing it; Tidepool doesn't ask it yet.
  - Update 2026-12-20: Tidepool now asks it. Preferences, the History window and the CLI show and print the folder's own path, while captures are still saved through the document portal path. A document portal older than version 5 of its interface can't give the path, and there the document portal path still shows.
- The app icon (updated 2026-12-20) is a spiral shell from Fluent Emoji on a teal tile with capture marks. The first placeholder was a blue tile with selection marks, too close to Ubuntu's Screenshot icon for Flathub's rule that icons be distinct. The shell's MIT License is installed with the app. The metainfo gives Flathub sand and plum brand colours for its banners. Flathub still needs screenshots and release notes in the metainfo, which Tidepool doesn't have yet.
  - Update 2026-12-20: Tidepool won't be submitted to Flathub. Flathub requires disclosing AI-generated code, doesn't accept AI-written or AI-assisted manifests or pull requests, and generally refuses apps with a short history. Tidepool is written with an AI assistant and started in November 2026. The Flatpak is offered as a bundle on GitHub releases instead, which doesn't need the screenshots.
