//! Desktop notifications after a capture, and the app actions behind their buttons.
//!
//! GNOME only shows notifications from apps with an installed launcher (`.desktop` file), and
//! drops the rest without reporting an error (`docs/spikes/clipboard.md`). Clicking a
//! notification or one of its buttons runs an app action, starting Tidepool over D-Bus if it
//! isn't running. The click comes with an activation token. GTK uses it for the next window
//! presented, which lets the flash window take focus to copy (ADR-0009), and it's passed on to
//! the apps Tidepool opens so they come to the front.

use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
};

use anyhow::Context as _;
use gtk::{gdk, gio, glib, prelude::*};

use crate::{
    capture::{self, Left, Outcome},
    glib_text, history,
    runtime::runtime,
};

/// Each capture's notification replaces the last one, so they don't pile up.
const ID: &str = "capture";

/// When a capture shows a notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    /// Only if something went wrong.
    Problems,
    Never,
}

/// Adds the actions notification buttons run.
pub fn install_actions(app: &adw::Application) {
    // The activation token is read here, on the main thread, as GDK isn't thread-safe.
    add_path_action(app, "open-file", |app, path| {
        let token = activation_token();
        spawn(app, async move { open_file(&path, false, token).await });
    });
    add_path_action(app, "show-file", |app, path| {
        let token = activation_token();
        spawn(app, async move { open_file(&path, true, token).await });
    });
    add_path_action(app, "retry-upload", |app, path| {
        let app = app.clone();
        let hold = app.hold();
        glib::spawn_future_local(async move {
            let _hold = hold;
            let result = capture::upload_saved(&app, &path, None, true).await;
            if let Err(err) = &result {
                tracing::warn!("could not retry the upload: {err:#}");
            }
            outcome(&app, &result, When::Always);
        });
    });
    add_text_action(app, "open-uri", |app, uri| {
        let token = activation_token();
        spawn(app, async move { open_uri(&uri, token).await });
    });
    add_text_action(app, "copy-text", |app, text| {
        let copying = app.clone();
        spawn_copy(
            app,
            async move { capture::copy_text(&copying, &text).await },
        );
    });
    add_path_action(app, "copy-image", |app, path| {
        let copying = app.clone();
        spawn_copy(
            app,
            async move { capture::copy_image(&copying, &path).await },
        );
    });
}

/// Whether something about a capture went wrong. Cancelling one doesn't count.
fn went_wrong(result: &anyhow::Result<Outcome>) -> bool {
    match result {
        Ok(Outcome::Saved { left, .. } | Outcome::Uploaded { left, .. }) => {
            matches!(left, Left::Failed(_))
        }
        Ok(Outcome::Cancelled) => false,
        Ok(Outcome::UploadFailed { .. }) | Err(_) => true,
    }
}

/// Shows the notification for how a capture ended, if `when` calls for one. A cancelled capture
/// shows none.
pub fn outcome(app: &adw::Application, result: &anyhow::Result<Outcome>, when: When) {
    match when {
        When::Always => {}
        When::Problems if went_wrong(result) => {}
        When::Problems | When::Never => return,
    }
    let notification = match result {
        Ok(Outcome::Saved { path, left }) => {
            let body = match left {
                Left::Image | Left::Link => "Copied to the clipboard".to_owned(),
                Left::Nothing => path
                    .file_name()
                    .map_or_else(String::new, |name| glib_text(&name.to_string_lossy())),
                Left::Failed(reason) => format!("Not copied: {}", glib_text(reason)),
            };
            // One that's only kept in the history has no file to point to.
            let notification = if history::keeps(path) {
                with_image("Screenshot taken", &body, path)
            } else {
                let notification = with_image("Screenshot saved", &body, path);
                add_path_button(&notification, "Show in Files", "show-file", path);
                notification
            };
            if matches!(left, Left::Failed(_)) {
                add_path_button(&notification, "Copy Image", "copy-image", path);
            }
            notification
        }
        Ok(Outcome::Uploaded {
            path,
            success,
            left,
        }) => {
            let url = &success.uploaded.url;
            let body = match left {
                Left::Link => format!("{url}\nLink copied to the clipboard"),
                Left::Image => format!("{url}\nImage copied to the clipboard"),
                Left::Nothing => url.clone(),
                Left::Failed(reason) => format!("{url}\nNot copied: {}", glib_text(reason)),
            };
            let notification = with_image("Screenshot uploaded", &body, path);
            notification
                .set_default_action_and_target_value("app.open-uri", Some(&url.to_variant()));
            notification.add_button_with_target_value(
                "Copy Link",
                "app.copy-text",
                Some(&url.to_variant()),
            );
            notification
        }
        Ok(Outcome::UploadFailed { path, error, left }) => {
            let fallback = match left {
                Left::Image => "The image was copied.",
                _ if history::keeps(path) => "The screenshot is in the history.",
                _ => "The screenshot was saved.",
            };
            let body = format!("{}\n{fallback}", glib_text(error));
            let notification = with_image("Upload failed", &body, path);
            notification.set_priority(gio::NotificationPriority::High);
            add_path_button(&notification, "Retry", "retry-upload", path);
            if matches!(left, Left::Failed(_)) {
                add_path_button(&notification, "Copy Image", "copy-image", path);
            }
            notification
        }
        Ok(Outcome::Cancelled) => return,
        Err(err) => {
            let notification = gio::Notification::new("Screenshot failed");
            notification.set_body(Some(&glib_text(&format!("{err:#}"))));
            notification.set_priority(gio::NotificationPriority::High);
            notification
        }
    };
    app.send_notification(Some(ID), &notification);
}

/// A notification showing the saved capture, which opens when the notification is clicked.
fn with_image(title: &str, body: &str, path: &Path) -> gio::Notification {
    let notification = gio::Notification::new(title);
    notification.set_body(Some(body));
    notification.set_icon(&gio::FileIcon::new(&gio::File::for_path(path)));
    notification.set_default_action_and_target_value("app.open-file", Some(&path_variant(path)));
    notification
}

fn add_path_button(notification: &gio::Notification, label: &str, action: &str, path: &Path) {
    notification.add_button_with_target_value(
        label,
        &format!("app.{action}"),
        Some(&path_variant(path)),
    );
}

/// Paths travel as byte strings, since they needn't be UTF-8.
fn path_variant(path: &Path) -> glib::Variant {
    glib::Variant::array_from_fixed_array(path.as_os_str().as_bytes())
}

/// Reads a path from a byte string. GLib byte strings may end in a NUL, which isn't part of the
/// path; a NUL anywhere else makes it invalid.
fn variant_path(variant: &glib::Variant) -> Option<PathBuf> {
    let bytes = variant.fixed_array::<u8>().ok()?;
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    (!bytes.contains(&0)).then(|| PathBuf::from(OsStr::from_bytes(bytes)))
}

fn add_path_action(
    app: &adw::Application,
    name: &str,
    run: impl Fn(&adw::Application, PathBuf) + 'static,
) {
    let action = gio::SimpleAction::new(name, Some(glib::VariantTy::BYTE_STRING));
    action.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, target| match target.and_then(variant_path) {
            Some(path) => run(&app, path),
            None => tracing::warn!("a notification action came without a path"),
        }
    ));
    app.add_action(&action);
}

fn add_text_action(
    app: &adw::Application,
    name: &str,
    run: impl Fn(&adw::Application, String) + 'static,
) {
    let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
    action.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, target| match target.and_then(|t| t.get::<String>()) {
            Some(text) => run(&app, text),
            None => tracing::warn!("a notification action came without text"),
        }
    ));
    app.add_action(&action);
}

/// Runs portal work on the Tokio runtime while holding the app, logging any failure.
fn spawn(app: &adw::Application, work: impl Future<Output = anyhow::Result<()>> + Send + 'static) {
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        let result = match runtime().spawn(work).await {
            Ok(result) => result,
            Err(err) => Err(err.into()),
        };
        if let Err(err) = result {
            tracing::warn!("{err:#}");
        }
    });
}

/// Runs a copy from a notification on the main thread while holding the app, logging a failure.
fn spawn_copy(app: &adw::Application, copy: impl Future<Output = Result<(), String>> + 'static) {
    let hold = app.hold();
    glib::spawn_future_local(async move {
        let _hold = hold;
        if let Err(reason) = copy.await {
            tracing::warn!(reason, "could not copy from the notification");
        }
    });
}

/// The activation token from the click that ran the current action, if any.
///
/// GTK 4.22 stores the token from an action's platform data with this deprecated API and has no
/// replacement for reading it back. Presenting a window uses it up, so it's only here when the
/// action hasn't opened one.
#[allow(deprecated)]
fn activation_token() -> Option<ashpd::ActivationToken> {
    let display = gdk::Display::default()?
        .downcast::<gdk_wayland::WaylandDisplay>()
        .ok()?;
    display
        .startup_notification_id()
        .map(|token| ashpd::ActivationToken::from(token.as_str()))
}

/// Opens `path` in its default app or, if `show`, its folder in the file manager with it
/// selected. Goes through the OpenURI portal, which brings the app to the front with the
/// click's activation token.
async fn open_file(
    path: &Path,
    show: bool,
    token: Option<ashpd::ActivationToken>,
) -> anyhow::Result<()> {
    let file =
        std::fs::File::open(path).with_context(|| format!("could not open {}", path.display()))?;
    let request = match show {
        true => {
            ashpd::desktop::open_uri::OpenDirectoryRequest::default()
                .activation_token(token)
                .send(&file)
                .await
        }
        false => {
            ashpd::desktop::open_uri::OpenFileRequest::default()
                .ask(false)
                .activation_token(token)
                .send_file(&file)
                .await
        }
    };
    request
        .and_then(|request| request.response())
        .with_context(|| format!("could not show {}", path.display()))
}

async fn open_uri(uri: &str, token: Option<ashpd::ActivationToken>) -> anyhow::Result<()> {
    let parsed = ashpd::Uri::parse(uri).with_context(|| format!("`{uri}` isn't a link"))?;
    ashpd::desktop::open_uri::OpenFileRequest::default()
        .ask(false)
        .activation_token(token)
        .send_uri(&parsed)
        .await
        .and_then(|request| request.response())
        .with_context(|| format!("could not open {uri}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_problems_count_as_going_wrong() {
        let path = PathBuf::from("/shots/a.png");
        let saved = |left| {
            Ok(Outcome::Saved {
                path: path.clone(),
                left,
            })
        };
        assert!(!went_wrong(&saved(Left::Image)));
        assert!(!went_wrong(&saved(Left::Nothing)));
        assert!(went_wrong(&saved(Left::Failed("no focus".to_owned()))));
        assert!(!went_wrong(&Ok(Outcome::Cancelled)));
        assert!(went_wrong(&Err(anyhow::anyhow!("no portal"))));
        assert!(went_wrong(&Ok(Outcome::UploadFailed {
            path,
            error: "offline".to_owned(),
            left: Left::Image,
        })));
    }

    #[test]
    fn paths_round_trip_through_variants() {
        let path = Path::new("/home/me/Pictures/Tidepool/shot \u{1F30A}.png");
        assert_eq!(variant_path(&path_variant(path)).as_deref(), Some(path));
        let not_utf8 = Path::new(OsStr::from_bytes(b"/tmp/\xff.png"));
        assert_eq!(
            variant_path(&path_variant(not_utf8)).as_deref(),
            Some(not_utf8)
        );
    }

    #[test]
    fn byte_strings_may_end_in_nul_but_not_contain_one() {
        let terminated = glib::Variant::array_from_fixed_array(b"/tmp/a.png\0");
        assert_eq!(
            variant_path(&terminated).as_deref(),
            Some(Path::new("/tmp/a.png"))
        );
        let interior = glib::Variant::array_from_fixed_array(b"/tmp/a\0b.png");
        assert_eq!(variant_path(&interior), None);
    }
}
