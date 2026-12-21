# 7. Rust with GTK4 and libadwaita

- Status: Accepted
- Date: 2026-11-29

## Context

ADRs 1 to 6 set these requirements for the stack:

- Talk to xdg-desktop-portal: Screenshot, ScreenCast, GlobalShortcuts, Background and Secret
- Speak Wayland protocols directly: `ext-image-copy-capture-v1`, `wlr-screencopy-unstable-v1`, layer-shell and `ext-data-control-v1`
- Pull a single frame from a PipeWire stream for window capture
- Run as a low-footprint background service with a CLI and a D-Bus interface
- Upload over HTTP, including S3 request signing
- Store secrets in the system keyring
- Show a tray icon and desktop notifications
- Ship as a Flatpak and an AUR package
  - Update 2026-12-20: no AUR package is planned; see Build and packaging.

GNOME is the primary target, so the UI should look native there. The project is also a portfolio piece.

## Decision

### Language and UI

- Rust, stable toolchain, 2024 edition.
- gtk4-rs and libadwaita-rs, using GObject subclassing and composite templates, with UI files written in Blueprint.
- Minimum library versions are GTK 4.18 and libadwaita 1.7 (GNOME 48, the first GNOME release with the GlobalShortcuts portal). Development and Flatpak builds use the GNOME 50 runtime (GTK 4.22, libadwaita 1.9).

### Platform integration

| Need | Crate or API |
| --- | --- |
| Portals: Screenshot, ScreenCast, GlobalShortcuts, Background | `ashpd` |
| Wayland protocols: screencopy, image-copy-capture, data-control | `wayland-client`, `wayland-protocols`, `wayland-protocols-wlr` |
| Selection overlay on wlroots and KDE | `gtk4-layer-shell` |
| Window frames from a ScreenCast stream | `pipewire` |
| KWin ScreenShot2 and Tidepool's public D-Bus interface | `zbus` |
| Single instance, CLI forwarding, notifications | `gio::Application`, `gio::Notification` |
| Tray icon (StatusNotifierItem) | `ksni` |
| Keyring: Secret Service, or the Secret portal inside Flatpak | `oo7` |

Update 2026-12-20: there's no public D-Bus interface in v1 ([ADR-0002](0002-resident-service-cli-dbus.md)'s update of 2026-12-20). `zbus` still comes in through `ashpd` and `ksni`.

### Networking, storage and images

| Need | Crate |
| --- | --- |
| HTTP uploads | `reqwest` with rustls and multipart |
| S3-compatible uploads | `rusty-s3` to sign requests, sent with `reqwest` |
| Config file (TOML in the XDG config dir, with a schema version) | `serde`, `toml` |
| History database | `rusqlite` with bundled SQLite |
| PNG and JPEG encoding | `image` |
| Lossy WebP encoding | `webp` |
| SFTP, after launch | `russh`, `russh-sftp` |

Update 2026-12-20: SFTP is dropped ([ADR-0006](0006-upload-fallback-chain.md)'s update of 2026-12-20), so `russh` and `russh-sftp` aren't needed.

### Runtime model

- The GTK main loop owns the UI. A Tokio runtime on worker threads runs network and disk work, and results return to the main loop over channels.
- `tracing` for logging, `thiserror` for library errors, `anyhow` at the application edge, `clap` for CLI parsing.
- `gettext-rs` so every user-facing string is translatable from the start. English only at launch.

### Code layout

A Cargo workspace with three crates:

- `tidepool-core`: workflows, config, history, upload providers and image encoding. It has no GTK dependency, so its tests are fast.
- `tidepool-capture`: the capture backends and the logic that picks one at runtime.
- `tidepool`: the application binary, containing the GTK UI, background service, CLI and D-Bus interface.

### Build and packaging

- `cargo build`, `cargo run` and `cargo test` work without any other build tool; `build.rs` compiles the Blueprint files and GResources.
- Meson wraps Cargo to install data files (desktop file, metainfo, icons, D-Bus service file) and drives the Flatpak and AUR builds.
- App ID: `io.github.jdoiron94.Tidepool`.
- The Flatpak uses the GNOME 50 runtime with the Rust SDK extension. Crate sources are vendored with `flatpak-cargo-generator`.
- The AUR package builds natively with Meson.
  - Update 2026-12-20: there won't be an AUR package. Tidepool ships as a Flatpak bundle on GitHub releases ([ADR-0015](0015-flatpak-sandbox.md)), and Meson still builds and installs it natively.

### Quality

- GitHub Actions runs `cargo fmt --check`, `cargo clippy -- -D warnings`, `cargo test`, `cargo deny` (licences and security advisories) and a Flatpak build on every pull request.
- Upload providers are tested against a mock HTTP server using `wiremock`.
- The wlroots capture backends are tested in CI against headless Sway.

## Options considered

- **C++ with Qt 6:** strong on KDE and used by Flameshot and Spectacle, but it looks out of place on GNOME, needs manual memory management, and requires more hand-written portal code.
- **Python with GTK4:** the fastest to build, but it uses more memory for an always-running service, and `gtk4-layer-shell` needs `LD_PRELOAD` under Python.
- **Go with gotk4:** good networking libraries, but cgo builds are slow, the Wayland client libraries are immature, and the portal calls would all be written by hand.
- **Vala with GTK4:** native to GNOME and lightweight, but niche, with thin tooling and no S3 library.
- **Tauri:** a TypeScript UI over a Rust backend, but WebKitGTK has Wayland rendering bugs and a frozen-frame overlay across monitors with different scaling is awkward in a webview.
- **Electron:** too heavy for a background service, and its built-in capture shows the system's screen picker on every capture.

## Consequences

- Every hard requirement is covered by a maintained crate, so the Wayland and portal work stays in Rust instead of hand-written bindings to C libraries.
- The learning curve is steeper than the alternatives: GObject subclassing in Rust, plus async code spanning the GLib and Tokio runtimes. Compiles are slower too.
- Native builds need system packages: the GTK 4, libadwaita, gtk4-layer-shell and PipeWire development packages, clang (for PipeWire's generated bindings), blueprint-compiler and Meson.
- **Risk to check early:** some compositors hide privileged protocols such as screencopy from sandboxed apps using `wp-security-context-v1`. Where that happens, the Flatpak build falls back to the portal backends, while the AUR build keeps direct capture.
  - Update 2026-11-29: the [compositor experiments](../spikes/compositors.md) confirmed this on Sway 1.11, which hides screen capture, window lists, layer-shell and data-control from Flatpak apps. A Flatpak build on Sway is limited to what GNOME offers, while a native build keeps everything. KWin 6.6 offers layer-shell and data-control to Flatpak apps too. Hyprland could not be tested headless.
- Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)). The screencopy, image-copy-capture and data-control protocols, `gtk4-layer-shell`, KWin's ScreenShot2 and CI against headless Sway are no longer needed, and the sandbox risk above no longer applies, since every build captures through the portal.
