# 2. Resident background service controlled by CLI and D-Bus

- Status: Accepted
- Date: 2026-11-29

## Context

- On Wayland, the app that copied something to the clipboard must stay running to hand the data over. When it exits, the clipboard content is gone unless a clipboard manager kept a copy.
- Captures triggered by a hotkey should start immediately. Launching a full GUI process for every capture adds noticeable delay.
- On compositors without the GlobalShortcuts portal, such as Sway, the only way to trigger Tidepool from a key is to run a command.

## Decision

Tidepool runs as a single-instance background service, started at login through the Background portal's autostart request.

The same executable is also the CLI. A command such as `tidepool run region-upload` forwards the request to the running instance over D-Bus, and D-Bus activation starts the service if it isn't running yet. The D-Bus interface is public and documented, so it can be scripted directly.

- Update 2026-12-20: there's no public D-Bus interface in v1. The CLI covers scripting: it runs any workflow or capture, prints the path or link, and exits with a status that says how it went. D-Bus only carries its requests to the running instance.

## Consequences

- Clipboard content stays available after the preview window closes.
  - Update 2026-12-20: there's no preview window in v1 ([ADR-0003](0003-hotkeys-run-workflows.md)'s update of 2026-12-20). This holds for every Tidepool window that copies.
- Idle memory and CPU use must stay low because the service is always running.
- **Needs a spike before the upload flow is built:** setting the clipboard after an upload finishes, when no Tidepool window has focus. Wayland compositors generally only accept clipboard changes from the focused client. The `ext-data-control-v1` protocol avoids this on wlroots and KDE; GNOME support has to be confirmed. Fallbacks are to keep the preview window focused until the URL is copied, or to offer Copy URL as a notification action.
  - Update 2026-11-29: the [clipboard and focus experiments](../spikes/clipboard.md) confirmed that GNOME rejects clipboard writes without focus and offers no data-control protocol. The response is in [ADR-0009](0009-clipboard-writes-need-focus.md).
