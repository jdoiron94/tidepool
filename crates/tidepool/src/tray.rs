//! The icon in the top bar, shown while hotkeys keep Tidepool running in the background
//! (ADR-0017).
//!
//! GNOME has no tray of its own. Its AppIndicator extension, which Ubuntu turns on and other
//! distributions package, shows StatusNotifierItems in the top bar, and the icon is one of those.
//! Without the extension nothing shows, and Tidepool keeps waiting for it to start.
//!
//! `ksni` serves the item on the Tokio runtime. It registers the connection's unique name rather
//! than owning a name of its own, so the Flatpak only needs to talk to the watcher. A click in the
//! menu is sent to the main thread, which runs the workflow or opens a window.
//!
//! Before each click, the extension gives Tidepool an activation token, and GNOME counts the click
//! as launching Tidepool until a window uses that token. The next window Tidepool opens does, so it
//! gets keyboard focus, which a copy needs (ADR-0009), and GNOME knows the launch is done.

use std::{cell::RefCell, time::Duration};

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use ksni::{MenuItem, OfflineReason, TrayMethods as _, menu::StandardItem};
use tokio::sync::{mpsc, watch};

use crate::{APP_ID, capture, config_file, hotkeys, runtime::runtime};

/// How long GNOME takes to close the menu after a click, with time to spare. A capture that started
/// sooner would include the menu.
const MENU_CLOSING: Duration = Duration::from_millis(400);

/// What a click in the menu asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Choice {
    /// Run the workflow with this name.
    Workflow(String),
    History,
    Preferences,
    Quit,
}

/// The item as the desktop sees it.
struct Item {
    /// The names of the workflows the menu runs.
    workflows: Vec<String>,
    /// Each click's choice, with its activation token if it came with one.
    chosen: mpsc::UnboundedSender<(Choice, Option<String>)>,
}

impl ksni::Tray for Item {
    // A left click opens the menu too, rather than doing something of its own to learn.
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        APP_ID.to_owned()
    }

    fn title(&self) -> String {
        "Tidepool".to_owned()
    }

    fn icon_name(&self) -> String {
        format!("{APP_ID}-symbolic")
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        entries(&self.workflows)
            .into_iter()
            .map(|entry| match entry {
                None => MenuItem::Separator,
                Some((label, choice)) => StandardItem {
                    label,
                    activate: Box::new(move |item: &mut Self| {
                        let token = ksni::current_xdg_activation_token();
                        let _ = item.chosen.send((choice.clone(), token));
                    }),
                    ..Default::default()
                }
                .into(),
            })
            .collect()
    }

    fn watcher_online(&self) {
        tracing::debug!("the top bar can show the tray icon again");
    }

    fn watcher_offline(&self, reason: OfflineReason) -> bool {
        tracing::info!(
            ?reason,
            "the top bar can't show the tray icon, so it will show when it can"
        );
        true
    }
}

/// The menu's entries, each a label and what it does, or `None` for a separator: the workflows,
/// then the windows, then Quit.
fn entries(workflows: &[String]) -> Vec<Option<(String, Choice)>> {
    let mut entries: Vec<_> = workflows
        .iter()
        .map(|name| Some((label(name), Choice::Workflow(name.clone()))))
        .collect();
    if !entries.is_empty() {
        entries.push(None);
    }
    entries.extend([
        Some(("History".to_owned(), Choice::History)),
        Some(("Preferences".to_owned(), Choice::Preferences)),
        None,
        Some(("Quit".to_owned(), Choice::Quit)),
    ]);
    entries
}

/// `text` as a menu label that shows it as it is. An underscore marks the next letter as the
/// item's access key, and two show one.
fn label(text: &str) -> String {
    text.replace('_', "__")
}

struct Tray {
    /// The workflows for the menu while the item shows, or `None` while it doesn't.
    wanted: watch::Sender<Option<Vec<String>>>,
    /// Keeps the menu up to date with the workflows.
    _monitor: Option<gio::FileMonitor>,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

/// Shows the icon whenever hotkeys keep Tidepool running, from now on. Nothing starts until they
/// first do.
pub fn follow_hotkeys(app: &adw::Application) {
    let app = app.downgrade();
    hotkeys::connect_status(move |_| {
        let Some(app) = app.upgrade() else {
            return glib::ControlFlow::Break;
        };
        if hotkeys::keep_running() && TRAY.with_borrow(Option::is_none) {
            start(&app);
        }
        refresh();
        glib::ControlFlow::Continue
    });
}

fn start(app: &adw::Application) {
    let (wanted, watching) = watch::channel(None);
    let (chosen, mut choices) = mpsc::unbounded_channel();
    TRAY.set(Some(Tray {
        wanted,
        _monitor: config_file::watch(refresh),
    }));
    runtime().spawn(serve(watching, chosen));
    let app = app.downgrade();
    glib::spawn_future_local(async move {
        while let Some((choice, token)) = choices.recv().await {
            let Some(app) = app.upgrade() else { return };
            choose(&app, choice, token);
        }
    });
}

/// Shows or hides the icon, with the workflows as the config file has them now.
fn refresh() {
    TRAY.with_borrow(|tray| {
        let Some(tray) = tray else { return };
        let workflows = hotkeys::keep_running().then(|| match config_file::load() {
            Ok(config) => config
                .workflows
                .into_iter()
                .map(|workflow| workflow.name)
                .collect(),
            Err(err) => {
                tracing::warn!("keeping the tray's menu as it was: {err:#}");
                tray.wanted.borrow().clone().unwrap_or_default()
            }
        });
        tray.wanted.send_if_modified(|wanted| {
            let changed = *wanted != workflows;
            *wanted = workflows;
            changed
        });
    });
}

fn choose(app: &adw::Application, choice: Choice, token: Option<String>) {
    tracing::debug!(
        ?choice,
        token = token.is_some(),
        "chosen from the tray's menu"
    );
    if choice != Choice::Quit
        && let Some(token) = token
    {
        use_for_next_window(&token);
    }
    match choice {
        Choice::Workflow(name) => capture::run_in_background(app, &name, MENU_CLOSING),
        Choice::History => app.activate(),
        Choice::Preferences => app.activate_action("preferences", None),
        Choice::Quit => app.quit(),
    }
}

/// Has the next window Tidepool presents use `token`: the History or Preferences window, the
/// region selector, or the flash window a copy opens. GTK uses a token it's given this way, as it
/// does an action's, and drops it once a window has used it.
#[allow(deprecated)]
fn use_for_next_window(token: &str) {
    if let Some(display) = gdk::Display::default()
        .and_then(|display| display.downcast::<gdk_wayland::WaylandDisplay>().ok())
    {
        display.set_startup_notification_id(token);
    }
}

/// Serves the item while `wanted` holds the workflows for its menu, and takes it away while it
/// holds `None`.
async fn serve(
    mut wanted: watch::Receiver<Option<Vec<String>>>,
    chosen: mpsc::UnboundedSender<(Choice, Option<String>)>,
) {
    loop {
        let Ok(workflows) = wanted
            .wait_for(Option::is_some)
            .await
            .map(|workflows| workflows.clone().unwrap_or_default())
        else {
            return;
        };
        let item = Item {
            workflows,
            chosen: chosen.clone(),
        };
        // Waiting for the watcher rather than giving up matters at login, where Tidepool can
        // start before the extension does.
        let handle = match item
            .disable_dbus_name(true)
            .assume_sni_available(true)
            .spawn()
            .await
        {
            Ok(handle) => handle,
            Err(err) => {
                tracing::warn!("the tray icon can't be shown: {err}");
                if wanted.changed().await.is_err() {
                    return;
                }
                continue;
            }
        };
        tracing::debug!("serving the tray icon");
        loop {
            if wanted.changed().await.is_err() {
                handle.shutdown().await;
                return;
            }
            let next = wanted.borrow_and_update().clone();
            match next {
                Some(workflows) => {
                    handle.update(|item| item.workflows = workflows).await;
                }
                None => {
                    tracing::debug!("no longer serving the tray icon");
                    handle.shutdown().await;
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(workflows: &[&str]) -> Vec<String> {
        let workflows: Vec<String> = workflows.iter().map(|name| name.to_string()).collect();
        entries(&workflows)
            .into_iter()
            .map(|entry| entry.map_or_else(|| "--".to_owned(), |(label, _)| label))
            .collect()
    }

    #[test]
    fn the_workflows_come_first() {
        assert_eq!(
            labels(&["Region to clipboard", "Upload"]),
            [
                "Region to clipboard",
                "Upload",
                "--",
                "History",
                "Preferences",
                "--",
                "Quit"
            ]
        );
    }

    #[test]
    fn no_workflows_leaves_no_separator_at_the_top() {
        assert_eq!(labels(&[]), ["History", "Preferences", "--", "Quit"]);
    }

    #[test]
    fn underscores_show_as_they_are() {
        assert_eq!(labels(&["region_upload"])[0], "region__upload");
    }

    #[test]
    fn a_workflow_runs_by_its_own_name() {
        let workflows = vec!["region_upload".to_owned()];
        let entries = entries(&workflows);
        assert_eq!(
            entries[0].as_ref().map(|(_, choice)| choice),
            Some(&Choice::Workflow("region_upload".to_owned()))
        );
    }
}
