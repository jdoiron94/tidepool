# 9. Copy to the clipboard only while a Tidepool window has focus

- Status: Accepted
- Date: 2026-11-29

## Context

The [clipboard and focus experiments](../spikes/clipboard.md) found that on GNOME 50:

- A client can only set the clipboard while one of its windows has keyboard focus. Writes from a windowless or unfocused client are silently dropped.
- Once set, the content stays available after the window closes, as long as the process keeps running.
- A long-running process that opens a window later still gets focus, even while the user is typing in another app.
- GNOME offers no data-control protocol, which on wlroots compositors and KDE Plasma lets clients write to the clipboard without focus.
- A notification click doesn't allow a copy on its own, but it carries an activation token that entitles a window opened in response to focus.
- A thumbnail that kept focus for 1.2 seconds swallowed 17 keystrokes from the app the user was typing in. The copy itself needs focus for under a millisecond.

Two kinds of workflow are affected:

- **Uploads.** The URL only exists once the upload finishes, after the selection overlay or preview window has usually closed.
- **Workflows with no Tidepool window**, such as a hotkey that saves the full screen and copies the image.

## Decision

- **Copy as early as possible, while a Tidepool window still has focus.** For region captures, copy the image the moment the selection is confirmed, before the overlay closes. When the preview window is part of the workflow, copy while it is open.
  - Update 2026-12-20: there's no preview window in v1 ([ADR-0003](0003-hotkeys-run-workflows.md)'s update of 2026-12-20), so copying never waits on one.
- **Uploads.** The window that started the upload turns into a small "Uploading…" window. It keeps focus until the URL arrives, copies it, then closes. If it loses focus first, Tidepool shows a notification with a Copy URL button instead.
- **Workflows with no Tidepool window on GNOME:**
  1. Open a minimal, undecorated flash window. As soon as it gains focus, copy and close it.
  2. Confirm with a notification, which doesn't take focus.
  3. If the flash window hasn't gained focus within 300 ms of being presented, close it and show a notification with a Copy button instead.
- **Copy buttons in notifications.** Clicking one opens a brief window, which GTK gives the click's activation token. The window copies as soon as it gains focus, then closes.
- **Data-control.** Where `ext-data-control-v1` or `zwlr-data-control-unstable-v1` is available (wlroots compositors, KDE Plasma), copy through it directly. Neither the flash window nor the fallbacks are needed there.

## Options considered

- **A thumbnail that stays up to confirm the copy.** It works, but keeps focus long enough to swallow keystrokes from the user's app.
- **Notification with a Copy button only.** Robust, because the click supplies an activation token, but it adds a click to every capture. It is kept as the fallback.
- **Copy the URL before uploading**, for providers whose URL is known in advance, such as S3 and some custom uploaders. This avoids the focus problem, but leaves a dead link on the clipboard if the upload fails, and Imgur and most hosts don't have predictable URLs.

## Consequences

- On GNOME, every workflow that copies must end in a focused Tidepool window, so the workflow engine runs the copy step on the UI side rather than in a background task.
- The flash window relies on GNOME giving focus to new windows without an activation token. That worked in testing but isn't guaranteed, and the 300 ms fallback keeps copying possible if a future GNOME release stops it.
- The flash window may flicker briefly in the centre of the screen, because apps can't position windows on GNOME.
  - Update 2026-11-29: building it showed the window must draw something, because on GNOME 50 a fully transparent window never gets focus. It is a one-pixel window drawn with its normal background, so any flicker is a single pixel. Launched from a terminal, it got focus about 15 ms after being presented, and copying and closing took about 7 ms more. A process's first window also waits 200–250 ms for GTK's renderer to start before it is presented, and the 300 ms timeout only starts after that.
- Behaviour differs by desktop: wlroots and KDE copy without focus, while GNOME relies on focused windows and falls back to notifications.
  - Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), so copying through data-control isn't built.
- Update 2026-11-29: on GNOME, focus alone isn't enough. A copy also needs an input serial newer than the current clipboard owner's, which GTK doesn't supply for a window that has only been focused. [ADR-0010](0010-own-wayland-clipboard-source.md) covers how Tidepool copies instead.
- Notifications only appear once GNOME Shell knows the app's launcher. Installed builds have one, but during development the launcher must be installed and given a few seconds to be noticed.

## Still to verify

- How many keystrokes the flash window swallows when it closes immediately after copying.
- Whether a window opened in response to a real global shortcut gets focus. The experiments triggered the background process with a file rather than the GlobalShortcuts portal; recheck once the portal is integrated.
  - Update 2026-12-17: it does. With the portal integrated ([ADR-0014](0014-workflows-and-hotkeys.md)), the flash window got focus on GNOME 50 each time a shortcut was pressed in another app, without using the shortcut's activation token.
