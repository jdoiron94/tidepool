# 4. Region selection over a frozen frame

- Status: Accepted
- Date: 2026-11-29

## Context

Tidepool needs its own region selector, with a magnifier, live size readout, arrow-key nudging and snapping. A selector drawn over the live desktop needs the layer-shell protocol, which wlroots compositors and KDE Plasma support and GNOME does not.

Selecting over the live desktop also means the screen can change during selection (tooltips closing, video playing), so the result may not match what the user saw.

## Decision

For a region capture, Tidepool first captures every monitor and then shows that frozen image in a fullscreen overlay on each monitor. The user selects on the frozen image, and Tidepool crops the selection from it.

The overlay uses layer-shell where the compositor supports it, and a fullscreen window on each monitor on GNOME.

## Consequences

- The selector looks and behaves the same on every desktop, and the result is exactly what the user saw while selecting.
- Monitor scaling has to be handled carefully. Selection coordinates are in logical pixels and the captured image is in physical pixels, and setups can mix fractional scaling with different scales per monitor. This mapping needs dedicated tests.
- On GNOME the Screenshot portal returns one image covering all monitors, which Tidepool must split according to the monitor layout.
- Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), so the selector is always a fullscreen window on each monitor, and layer-shell isn't used. Snapping to window edges is dropped, because GNOME doesn't tell apps where windows are. The magnifier, size readout and arrow-key nudging still apply.
