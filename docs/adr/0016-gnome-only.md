# 16. Support GNOME only, capturing through the portals

- Status: Accepted
- Date: 2026-12-20
- Supersedes: [ADR-0001](0001-wayland-only-capture-backends.md)

## Context

[ADR-0001](0001-wayland-only-capture-backends.md) planned v1 support for GNOME, KDE Plasma, Sway and Hyprland, with a capture backend for each desktop family: `ext-image-copy-capture-v1` and `wlr-screencopy-unstable-v1` for wlroots compositors, KWin's ScreenShot2 for Plasma, and xdg-desktop-portal for GNOME and everywhere else. Each backend was to be tested on its own desktop, with the results kept in a support matrix in the README.

Only the portal backend has been built, and everything Tidepool does has only been tried on GNOME 50. There is no real KDE Plasma, Sway or Hyprland setup to test on. The [compositor experiments](../spikes/compositors.md) ran Sway and KWin headless, which showed what protocols each offers but not how Tidepool behaves on a real desktop, and Hyprland couldn't be run headless at all. Supporting a desktop that is never tested would mean claiming something nobody has checked.

## Decision

- **Tidepool supports GNOME 48 or later, on Wayland.** GNOME 48 is the first release with the GlobalShortcuts portal ([ADR-0007](0007-rust-gtk4-libadwaita.md)). X11 stays unsupported.
- **Capture goes through xdg-desktop-portal only:** Screenshot for monitors and the whole desktop, and ScreenCast with PipeWire for windows. The backend interface stays, with the portal as its one implementation.
- **The work that only served other desktops is dropped:** the image-copy-capture, screencopy and KWin backends, the layer-shell selector ([ADR-0004](0004-frozen-frame-region-selection.md)), copying through data-control ([ADR-0009](0009-clipboard-writes-need-focus.md)), snapping the selection to window edges, CI against headless Sway ([ADR-0007](0007-rust-gtk4-libadwaita.md)) and the support matrix.
- Tidepool may start on another Wayland desktop with the same portals, but that isn't tested or supported.

## Options considered

- **Keep all four desktops and test them headless or in virtual machines.** Headless compositors don't show how focus, input and multiple monitors behave on real hardware, which is where capture and copying go wrong, and Hyprland doesn't run headless.
- **Keep the other desktops as untested targets.** The README and Flathub listing would promise support that nothing backs up.

## Consequences

- Every build captures the same way, Flatpak or native, so ADR-0007's risk that a sandbox hides screencopy no longer applies.
- Tidepool is limited to what GNOME's portals allow. Window capture shows GNOME's window picker, the first screenshot may ask for permission, and the selector is a fullscreen window on each monitor.
- Snapping the selection to window edges is out of scope, because GNOME doesn't tell apps where windows are.
- Every copy goes through a focused Tidepool window ([ADR-0009](0009-clipboard-writes-need-focus.md), [ADR-0010](0010-own-wayland-clipboard-source.md)).
- Preferences still has lines for Sway's and Hyprland's config, built before this decision for desktops without the GlobalShortcuts portal. They only show where that portal is missing, so GNOME 48 and later never shows them, and they are untested.
- Supporting another desktop later needs a new record and a real setup to test it on.
