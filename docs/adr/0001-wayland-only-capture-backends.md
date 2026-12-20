# 1. Wayland only, with a capture backend per compositor family

- Status: Superseded by [ADR-0016](0016-gnome-only.md), which supports GNOME only and captures through the portals
- Date: 2026-11-29

## Context

Wayland has no single screenshot API for third-party apps. Each desktop family offers something different:

- **wlroots-based compositors** (Sway, Hyprland, river, niri and others) expose screencopy protocols: `wlr-screencopy-unstable-v1`, and its successor `ext-image-copy-capture-v1`, which can also capture individual windows. Hyprland additionally has `hyprland-toplevel-export`.
- **GNOME** exposes no capture protocol to third-party clients. Apps must use xdg-desktop-portal: the Screenshot portal for full-screen captures (after a one-time permission prompt), or the ScreenCast portal plus PipeWire for single windows. GNOME Shell's own screenshot D-Bus API is restricted to allowlisted apps.
- **KDE Plasma** supports the portals, and also has a KWin screenshot D-Bus API that is only available to apps that request it in their desktop file.

The main developer runs GNOME, which is the most restrictive of the three.

## Decision

Tidepool supports Wayland only.

Capture goes through a backend interface with one implementation per capture method. At runtime Tidepool checks what the compositor offers and picks a backend in this order:

1. `ext-image-copy-capture-v1`, then `wlr-screencopy-unstable-v1`, where the compositor advertises them
2. KWin's ScreenShot2 D-Bus API on KDE Plasma, when access is granted
3. xdg-desktop-portal: Screenshot for full-screen captures, ScreenCast plus PipeWire for window captures. This is the path on GNOME and the fallback everywhere else.

GNOME is the primary development and test target. KDE Plasma and the wlroots compositors Sway and Hyprland are also supported in v1.

## Consequences

- Each backend is its own code path and has to be tested on its own desktop. The wlroots backends can run in CI against headless Sway. The portal and KWin backends need manual testing, recorded in a support matrix in the README.
- On GNOME, window capture shows the system's window picker, and the first full-screen capture shows a permission prompt.
- Snapping the selection to window edges only works where the compositor shares window positions (Sway and Hyprland IPC).
- X11-only users are not supported.
- Update 2026-11-29: the [compositor experiments](../spikes/compositors.md) added three details:
  - The same compositor offers different protocols to native and Flatpak builds (Sway hides capture from Flatpak apps), so backend selection must check what Tidepool is actually offered.
  - Sway 1.11 offers no window capture source, so window capture there crops a full-screen capture using the window's position from Sway's IPC.
  - KWin withholds restricted protocols, such as its window list, unless the app's launcher declares them in `X-KDE-Wayland-Interfaces`. Tidepool's launcher must declare the KDE protocols and D-Bus interfaces it uses.
