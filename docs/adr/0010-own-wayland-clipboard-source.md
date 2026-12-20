# 10. Set the clipboard through Tidepool's own Wayland data source

- Status: Accepted
- Date: 2026-11-29

## Context

[ADR-0009](0009-clipboard-writes-need-focus.md) has Tidepool copy while one of its windows has focus. Building monitor and desktop capture showed that focus alone isn't enough on GNOME:

- A clipboard write (`wl_data_device.set_selection`) carries the serial of an input event. GTK 4.22 uses the serial of the last key or button press its windows received (`_gdk_wayland_seat_get_last_implicit_grab_serial`). Receiving keyboard focus doesn't update it.
- Mutter 50.1 ignores a write whose serial is no newer than the current clipboard owner's (`meta_wayland_data_device_set_selection`), and doesn't tell the app. GTK goes on believing it owns the clipboard, so a Tidepool process waiting to serve its copy never exits.
- The flash window copies before it has received any input, so it sent serial 0. Its copies were dropped whenever another app owned the clipboard, which is nearly always. Region capture wasn't affected, because the user clicks or presses a key in the selector before it copies.
- The [clipboard experiments](../spikes/clipboard.md) missed this because every write scenario started with no clipboard owner.

## Decision

- **Tidepool offers the clipboard itself rather than through GTK's clipboard API.** It creates its own `wl_data_source`, `wl_data_device` and `wl_keyboard` on GTK's Wayland connection, and sets the selection with the serial from the `wl_keyboard.enter` event its focused window just received. Mutter accepts any serial newer than the current owner's, and a focus serial always is.
- **Every copy goes this way**, region captures included, so there is one clipboard path.
- **The image is offered as `image/png` the moment a window has focus.** The PNG is encoded afterwards, and pastes made in the meantime wait for it, so the window that copies can close at once. The same encoded PNG is saved to disk.
- **Tidepool keeps running until the compositor cancels its data source**, which happens when anything else is copied, and then releases its hold on the process.

## Options considered

- **Keep GTK's clipboard and wait for input first.** Not possible for workflows with no window, such as a hotkey that captures a monitor.
- **A notification with a Copy button for every copy without a window.** The click supplies the input, but it adds a click to every capture. It remains the fallback when focus never arrives (ADR-0009).
- **A separate Wayland connection.** Mutter only accepts writes from the client that has keyboard focus, and a second connection is a different client from the one that owns the window.

## Consequences

- Tidepool reaches GTK's connection through the gdk4-wayland bindings and dispatches its own events from that connection alongside GTK's.
- Paste targets can hand over non-blocking pipes (Mutter's Xwayland bridge does), so Tidepool makes them blocking and writes from a worker thread.
- Only `image/png` is offered. An app that only accepts other image formats can't paste a capture.
- The data-control protocols ADR-0009 plans for wlroots compositors and KDE Plasma belong in the same module.
- The serial rule is Mutter's. The wlroots compositors and KWin each validate serials their own way, which needs checking when their backends are built.
- Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), so neither data-control nor the other compositors' serial rules are needed.
