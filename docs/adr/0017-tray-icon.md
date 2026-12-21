# 17. A tray icon while hotkeys keep Tidepool running

- Status: Accepted
- Date: 2026-12-20

## Context

[ADR-0003](0003-hotkeys-run-workflows.md) planned a tray menu that runs workflows, and [ADR-0007](0007-rust-gtk4-libadwaita.md) chose `ksni` for it. [ADR-0014](0014-workflows-and-hotkeys.md) left it unbuilt.

With hotkeys on, Tidepool starts at login and runs without a window ([ADR-0014](0014-workflows-and-hotkeys.md)). Nothing shows that it's running, and the only way to reach its windows or quit it is to open it from the app grid.

GNOME has no tray of its own. Apps' StatusNotifierItems show in the top bar only through the AppIndicator extension, which Ubuntu installs and turns on, and which other distributions package. The extension runs a StatusNotifierWatcher on the session bus. An app registers its item with the watcher and serves the item, and its menu as `com.canonical.dbusmenu`, over D-Bus.

## Decision

- **The icon shows while hotkeys keep Tidepool running:** from when they're turned on, or registered at login, until they're turned off, fail, or Tidepool quits. Tidepool doesn't keep running for the icon alone, so without hotkeys there's no icon.
- **Its menu lists the workflows, then History, Preferences and Quit.** A left click opens it too. A workflow chosen there runs as it does for its hotkey, but waits 400 ms first so that GNOME's menu has closed before the screen is captured.
  - Update 2026-12-20: GNOME's extension sends an activation token before each click, and GNOME treats the click as launching Tidepool until a window uses it. Tidepool now passes the token to the next window it opens: History, Preferences, the region selector, or the flash window a copy needs ([ADR-0009](0009-clipboard-writes-need-focus.md)). That window can then get keyboard focus. In the headless test session, opening History after a workflow had run showed GNOME's busy cursor for about 15 seconds, with or without the token, so this couldn't be confirmed there. On a GNOME desktop with the Flatpak, `region-save` and `monitor-save` copied when chosen from the menu, and History then opened without a busy cursor.
- **The icon is a monochrome whelk, `io.github.jdoiron94.Tidepool-symbolic`.** It's installed in the hicolor theme and found by name, so GNOME recolours it to suit the top bar. It was drawn for Tidepool as one filled path, because GNOME recolours a symbolic icon by forcing the fill of every shape in it, which breaks strokes and masks.
- **`ksni` serves the item** on the Tokio runtime. It registers the connection's unique name with the watcher (`disable_dbus_name`) rather than owning a name of its own, so the Flatpak needs only `--talk-name=org.kde.StatusNotifierWatcher` ([ADR-0015](0015-flatpak-sandbox.md)).
- **Without a watcher, Tidepool waits for one** (`assume_sni_available`), since at login it can start before the extension does.

## Options considered

- **Always show the icon, and keep Tidepool running for it.** The icon would always be there to reach Tidepool, but a process would run all session for people who never use hotkeys.
- **A setting to hide the icon.** It can come later if people ask for it.
- **Writing the item on zbus 6, which `ashpd` already brings.** There would be no second copy of zbus, but Tidepool would have to implement and maintain StatusNotifierItem and dbusmenu, and re-register when the watcher restarts. `ksni` already does all of that.
- **Owning `org.kde.StatusNotifierItem-PID-ID`, as the specification suggests.** The Flatpak would need `--own-name=org.kde.*`, which Flathub reviewers question, and GNOME's extension accepts unique names.
- **A GNOME Shell extension of Tidepool's own.** It could show more than a menu, but it would be a second project, in JavaScript, that has to be updated for each GNOME release.

## Consequences

- Two versions of zbus are built: 5 for `ksni` and 6 for `ashpd`. That adds build time and size until `ksni` moves to zbus 6.
- Where the AppIndicator extension isn't installed, as on Fedora and Arch by default, there's no icon. Everything else works as before, and Tidepool logs that the top bar can't show it.
- A workflow chosen from the menu starts 400 ms later than from its hotkey. A workflow's own delay counts from the click, so the longer of the two applies.
- The menu follows the config file. Underscores in workflow names are doubled, since a single one marks an access key. GNOME's extension undoes only the first, so in a name with more than one underscore, the others show doubled.
- The icon and the hotkeys come and go together. Quit, in the icon's menu or the main window's, stops both until Tidepool is opened again or the next login.
- The icon is Tidepool's own drawing, so unlike the app icon it brings no licence with it.
