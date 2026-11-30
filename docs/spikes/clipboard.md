# Clipboard and focus experiments

These experiments answer the open question in [ADR-0002](../adr/0002-resident-service-cli-dbus.md): can Tidepool set the clipboard when none of its windows has keyboard focus, for example when an upload finishes after the preview window has closed? The design response is [ADR-0009](../adr/0009-clipboard-writes-need-focus.md).

They were run with a throwaway GTK test app, which is not part of the repository.

## Method

In each experiment, a writer tries to put unique content on the clipboard. A separate reader then fetches the clipboard through Xwayland (`GDK_BACKEND=x11`). Xwayland needs no focus to read, so it shows what the compositor actually accepted. In every run, a scenario where the writer was known to have focus confirmed that the reader worked.

## Clipboard writes

### GNOME 50.1 (Ubuntu 26.04), 2026-11-29

Wayland clipboard globals offered: `wl_data_device_manager` v3 and `zwp_primary_selection_device_manager_v1` v1. Neither `ext_data_control_manager_v1` nor `zwlr_data_control_manager_v1` is offered.

| Scenario | What the writer does | Result |
| --- | --- | --- |
| No window | Never opens a window | Rejected |
| Focused | Writes while its window is focused | Accepted |
| After hide | Focuses its window, hides it, then writes | Rejected |
| Focused, then hide | Writes while focused, then hides its window and keeps running | Accepted, and still readable after the window is hidden |
| Late window | Runs 5 s without a window, then opens one and writes once focused | Window got focus; accepted |

## Thumbnail experiment

Tests the brief-thumbnail idea for workflows with no Tidepool window.

A windowless background process stood in for the Tidepool service, and a separate "type here" window stood in for the app the user is working in. The user typed into it continuously. 3 seconds after the first keystroke, the background process showed a thumbnail that copied an image once focused and closed 1.2 seconds later. Both processes logged focus changes and the keystrokes they received.

### GNOME 50.1 (Ubuntu 26.04), 2026-11-29

| Measure | Result |
| --- | --- |
| Thumbnail got focus while the user was typing in another app | Yes, 19 ms after it was presented |
| Trigger to focused | 248 ms |
| Image on the clipboard afterwards | Yes |
| Focus returned to the typing window after the thumbnail closed | Yes, 11 ms later |
| Keystrokes the thumbnail swallowed | 17, lost from the user's app |

The copy happens within a millisecond of gaining focus. The keystrokes were lost only because the thumbnail kept focus while showing its confirmation. GNOME placed the thumbnail in the centre of the screen, since apps can't choose a window's position there.

## Notification experiment

Tests a notification with a Copy button as the alternative to a thumbnail.

Two notifications appeared in turn and the user clicked Copy on each. Round 1 set the clipboard straight from the click, with no window. Round 2 opened a tiny window on the click, copied once it was focused, and closed it immediately.

### GNOME 50.1 (Ubuntu 26.04), 2026-11-29

| Round | Result |
| --- | --- |
| Copy straight from the click, no window | Rejected |
| Open a tiny window on the click, copy, close | Accepted. Focused 23 ms after it was presented, held focus for about 6 ms, 211 ms from click to copy |

GNOME Shell passes an activation token with every click (`activation-token` and `desktop-startup-id` in the platform data), and GTK applies it to the next window the app presents. A window opened in response to the click is therefore entitled to focus, rather than relying on GNOME's leniency towards new windows.

GNOME Shell only shows notifications from apps it has a launcher (`.desktop` file) for. It took about 6 seconds to notice a newly installed launcher. Until then it rejected the app's notifications with `org.gtk.Notifications.Error.InvalidApp`, and because GLib sends notifications without waiting for a reply, nothing reported the failure.

## Conclusions

- On GNOME, a client can only set the clipboard while one of its windows has keyboard focus. Writes from a windowless or unfocused client are silently dropped.
- Once set, the content stays available after the window closes, as long as the process keeps running. This confirms the resident-service design in ADR-0002.
- A long-running process that opens a window later still gets focus, even while the user is typing in another app, so the background service can show a focused selection overlay.
- GNOME offers no data-control protocol, so there is no way around the focus requirement there.
- A notification click alone doesn't allow a copy, but it supplies an activation token that lets a brief window take focus and copy.
- Correction, 2026-11-29: every write scenario started with no clipboard owner, so the experiments couldn't show that Mutter also ignores a write whose serial is no newer than the current owner's. GTK gives a window that has only been focused serial 0, so its copies are dropped whenever another app owns the clipboard. See [ADR-0010](../adr/0010-own-wayland-clipboard-source.md).

## Not yet tested

- KDE Plasma, Sway and Hyprland. They offer data-control protocols, so writes without focus are expected to work there.
- Whether a window opened in response to a real global shortcut gets focus. The experiments triggered the background process with a file rather than the GlobalShortcuts portal.
- How many keystrokes a flash window that closes immediately after copying swallows.
