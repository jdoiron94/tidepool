# Compositor protocol experiments

These experiments check which Wayland protocols Tidepool can use on each desktop it targets, and whether compositors hide them from sandboxed apps. They answer the risk noted in [ADR-0007](../adr/0007-rust-gtk4-libadwaita.md): some compositors withhold privileged protocols such as screen capture from Flatpak apps. GNOME is covered separately in [the clipboard experiments](clipboard.md); it offers none of these protocols to any app.

They were run with a throwaway probe and container setup, which are not part of the repository.

## Method

Each compositor ran headless in an Ubuntu 26.04 container. For each one, a probe:

1. Listed the protocols offered to an ordinary client.
2. Opened a socket through `wp-security-context-v1` with the same tags Flatpak uses (sandbox engine `org.flatpak`, app ID `io.github.jdoiron94.Tidepool`), and listed the protocols offered to a client connecting through it. This is the mechanism compositors use to recognise Flatpak apps, so it shows what a Flatpak build of Tidepool would see without building one.
3. Took a real screenshot with `grim` (which uses `wlr-screencopy`) and made a real copy with `wl-copy` (which uses data-control and needs no focus), both through the normal connection and through the sandboxed one. Copies were checked by pasting from the normal connection.

For KWin, a second run installed a Tidepool launcher declaring KDE's restricted protocols in `X-KDE-Wayland-Interfaces`, to check how apps unlock them.

## Results, 2026-11-29

Each cell is *ordinary app / Flatpak-tagged app*.

| Protocol | Purpose | Sway 1.11 | KWin 6.6.7 | KWin 6.6.7 with Tidepool launcher |
| --- | --- | --- | --- | --- |
| `zwlr_screencopy_manager_v1` | Screen capture (wlroots) | yes / **no** | no / no | no / no |
| `ext_image_copy_capture_manager_v1` | Screen capture (ext) | yes / **no** | no / no | no / no |
| `ext_output_image_capture_source_manager_v1` | Capture source: monitors | yes / yes | no / no | no / no |
| `ext_foreign_toplevel_image_capture_source_manager_v1` | Capture source: windows | no / no | no / no | no / no |
| `zkde_screencast_unstable_v1` | Screen capture (KDE) | no / no | no / no | no / no |
| `ext_foreign_toplevel_list_v1` | Window list (ext) | yes / **no** | no / no | no / no |
| `zwlr_foreign_toplevel_manager_v1` | Window list (wlroots) | yes / **no** | no / no | no / no |
| `org_kde_plasma_window_management` | Window list (KDE) | no / no | no / no | **yes / yes** |
| `zwlr_layer_shell_v1` | Overlay (layer-shell) | yes / **no** | yes / yes | yes / yes |
| `ext_data_control_manager_v1` | Clipboard without focus (ext) | yes / **no** | yes / yes | yes / yes |
| `zwlr_data_control_manager_v1` | Clipboard without focus (wlroots) | yes / **no** | no / no | no / no |
| `xdg_activation_v1` | Focus handover | yes / yes | yes / yes | yes / yes |
| `wp_security_context_manager_v1` | Sandbox tagging | yes / no | yes / no | yes / no |

| Real operation | Sway 1.11 | KWin 6.6.7 |
| --- | --- | --- |
| Screenshot, ordinary app | Worked (1280×720) | Not possible: no `wlr-screencopy` |
| Screenshot, Flatpak-tagged app | Failed: `wlr-screencopy` hidden | Not possible: no `wlr-screencopy` |
| Copy without focus, ordinary app | Worked | Worked |
| Copy without focus, Flatpak-tagged app | Failed: data-control hidden | Worked |

Both compositors gave identical results across repeated runs.

## Findings

- **Sway hides every privileged protocol from Flatpak apps:** screen capture, window lists, layer-shell and data-control. It has no setting to change this. A Flatpak build of Tidepool on Sway gets only what GNOME offers. It must capture through the desktop portal (`xdg-desktop-portal-wlr`), select regions in fullscreen windows rather than layer-shell overlays, and copy only while focused, as ADR-0009 describes for GNOME.
- **A native build on Sway gets everything** except window capture: Sway 1.11 offers no window capture source. Window capture there needs the full-screen capture cropped to the window's position from Sway's IPC.
- **KWin offers layer-shell and data-control to every app, sandboxed or not.** It offers no `wlr-screencopy` or `ext-image-copy-capture`. Screenshots on KDE go through KWin's `org.kde.KWin.ScreenShot2` D-Bus service or the portal, as ADR-0001 already expects.
- **KWin's restricted protocols are unlocked by the launcher.** KWin withheld `org_kde_plasma_window_management` until a Tidepool launcher declared it in `X-KDE-Wayland-Interfaces`. It then offered it to both the ordinary app (matched by executable path) and the Flatpak-tagged app (matched by app ID). Tidepool's launcher must declare the KDE protocols and D-Bus interfaces it uses.
- **`xdg-activation-v1` is available to sandboxed apps everywhere**, so focus handover from notifications works in Flatpak too.
- **Backend choice must follow what is actually offered, not which compositor is running.** The same compositor offers different protocols to native and Flatpak builds.

## Not tested

- **Hyprland 0.53.3.** It would not start headless in the container, with or without the host's NVIDIA driver mounted (`CBackend::create() failed` before any log output). It needs a real Hyprland session, or the `vkms` virtual display module.
- **KWin's real capture paths.** In headless KWin, `zkde_screencast` wasn't loaded (it needs PipeWire), and the screenshot effect behind `ScreenShot2` didn't load under software rendering. Both need a real Plasma session.
- **`ext-image-copy-capture` in practice.** `grim` 1.4 only uses `wlr-screencopy`, so the newer protocol was only checked for presence.
- **Real Flatpak builds and portals.** The security-context socket reproduces how compositors classify Flatpak apps, but portal-based capture inside a real Flatpak hasn't been tried.
- **Headless behaviour in general.** A full desktop session may load plugins a headless compositor doesn't.
