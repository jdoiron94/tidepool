# 3. Hotkeys run user-defined workflows

- Status: Accepted
- Date: 2026-11-29

## Context

Users want different hotkeys for different tasks. For example, one key selects a region, uploads it and copies the URL, while another saves the full screen and copies the image.

Wayland apps cannot register global hotkeys themselves. The GlobalShortcuts portal is implemented on KDE Plasma, GNOME 48 and later, and Hyprland, but not by `xdg-desktop-portal-wlr`, which Sway uses.

## Decision

- A **workflow** is a capture mode, its options (delay, cursor), and an ordered list of after-capture steps: preview, save, upload, copy image or URL, notify.
  - Update 2026-12-20: the cursor option is dropped. GNOME's Screenshot portal, which region, monitor and whole-desktop captures go through ([ADR-0016](0016-gnome-only.md)), always leaves the cursor out and offers no option to include it. Only the ScreenCast portal could draw it in, at the cost of GNOME's screen-sharing dialog and indicator.
  - Update 2026-12-20: there's no preview window in v1, so a workflow's steps are save, upload, copy and notify. The History window can copy, upload or remove a capture afterwards.
- Users create and edit workflows in settings. Hotkeys, the tray menu, the CLI and D-Bus all refer to a workflow by name, for example `tidepool run region-upload`.
  - Update 2026-12-20: there's no public D-Bus interface in v1 ([ADR-0002](0002-resident-service-cli-dbus.md)'s update of 2026-12-20), so workflows are run by hotkeys, the tray menu and the CLI.
- Tidepool ships default workflows covering the common cases: region, window and full screen, each in a save version and an upload version.
- Where the GlobalShortcuts portal is available, Tidepool registers one shortcut per workflow through it. The desktop has the final say over which keys are used and may ask the user to confirm them in system settings.
- Where the portal is missing, the settings page shows the exact command for each workflow and a ready-to-paste keybinding snippet for Sway or Hyprland.
  - Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), so the Sway and Hyprland snippets were removed. Each workflow's command can still be copied with Copy Command in its menu.

## Consequences

- Hotkeys, the tray, the CLI and D-Bus all use one execution engine.
- On desktops with the portal, part of the key assignment happens in system settings rather than inside Tidepool.
- The workflow config format needs a version number so it can change without breaking users' setups.
