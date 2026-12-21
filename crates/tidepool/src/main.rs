mod capture;
mod cli;
mod clipboard;
mod config_file;
mod flash;
mod form;
mod history;
mod history_row;
mod host_paths;
mod hotkeys;
mod notify;
mod preferences;
mod runtime;
mod secret;
mod selector;
mod tray;
mod upload;
mod uploader_form;
mod uploaders;
mod window;
mod workflow_form;

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use clap::Parser as _;
use gtk::{gio, glib};

use tidepool_core::{
    config::General,
    workflow::{self, ToCopy, Workflow},
};

use crate::{
    capture::Capturing,
    cli::{CaptureMode, Cli, Command},
    preferences::TidepoolPreferences,
    window::TidepoolWindow,
};

const APP_ID: &str = "io.github.jdoiron94.Tidepool";

/// Whether Tidepool is running as a Flatpak (ADR-0015).
fn in_flatpak() -> bool {
    std::path::Path::new("/.flatpak-info").exists()
}

/// What starts Tidepool from a shell, as in a workflow's copied command. The Flatpak's `tidepool`
/// is only on the sandbox's `PATH`, so it's started through `flatpak run`.
fn shell_program() -> String {
    match in_flatpak() {
        true => format!("flatpak run {APP_ID}"),
        false => "tidepool".to_owned(),
    }
}

/// Lets the running instance answer a command line this process forwards to it, inside Flatpak.
///
/// The running instance prints a command's output and errors by calling back to the process that
/// forwarded it (ADR-0002). Flatpak's D-Bus proxy only lets those calls through to a connection
/// that owns a name under the app ID, so without one the output is lost and only the exit status
/// arrives. GApplication forwards over GLib's shared session connection, so a name owned on it
/// covers that, as long as the connection is kept: GLib closes it once nothing holds it, and
/// GApplication would then open another without the name.
fn answerable_in_flatpak() -> Option<gio::DBusConnection> {
    if !in_flatpak() {
        return None;
    }
    let bus = match gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) {
        Ok(bus) => bus,
        Err(err) => {
            tracing::debug!(%err, "could not connect to own a name to be answered on");
            return None;
        }
    };
    let unique = bus.unique_name().unwrap_or_default();
    // DBUS_NAME_FLAG_DO_NOT_QUEUE: the name is this connection's alone anyway.
    let request = (command_line_name(&unique), 4u32).to_variant();
    let owned = bus.call_sync(
        Some("org.freedesktop.DBus"),
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "RequestName",
        Some(&request),
        None,
        gio::DBusCallFlags::NONE,
        -1,
        gio::Cancellable::NONE,
    );
    if let Err(err) = owned {
        tracing::debug!(%err, "could not own a name to be answered on");
    }
    Some(bus)
}

/// The name this process owns to be answered on, from its connection's unique name, such as
/// `:1.202`. A unique name can't be part of a well-known one as it is.
fn command_line_name(unique: &str) -> String {
    let id = unique.trim_start_matches(':').replace('.', "_");
    format!("{APP_ID}.CommandLine.c{id}")
}

/// State shared by command-line invocations handled in this process.
#[derive(Default)]
struct Invocations {
    /// The exit status for a command line run in this process rather than forwarded to it. GLib
    /// fixes that status when the handler returns, before an async capture has finished.
    local_status: Cell<Option<u8>>,
}

fn main() -> glib::ExitCode {
    init_logging();
    // Secrets are read from this process's terminal, and an import may store some, so these
    // commands run here rather than in the primary instance.
    match Cli::try_parse() {
        Ok(Cli {
            command: Some(Command::Secret { action }),
        }) => return secret::run(action),
        Ok(Cli {
            command: Some(Command::Uploader { action }),
        }) => return uploaders::run(action),
        _ => {}
    }

    gio::resources_register_include!("tidepool.gresource")
        .expect("failed to register bundled resources");
    let _answerable = answerable_in_flatpak();

    // Command lines are handled by the primary instance, so a command run while Tidepool is
    // already running is forwarded to it (ADR-0002).
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let invocations = Rc::new(Invocations::default());

    notify::install_actions(&app);
    app.add_action_entries([
        gio::ActionEntry::builder("preferences")
            .activate(|app: &adw::Application, _, _| show_preferences(app))
            .build(),
        gio::ActionEntry::builder("about")
            .activate(|app: &adw::Application, _, _| show_about(app))
            .build(),
        gio::ActionEntry::builder("quit")
            .activate(|app: &adw::Application, _, _| app.quit())
            .build(),
    ]);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);
    app.set_accels_for_action("app.quit", &["<Control>q"]);
    app.connect_startup(|app| {
        tray::follow_hotkeys(app);
        // Started in the background, at login or by a notification. A command that's run while
        // Tidepool isn't running leaves the hotkeys alone, so that it ends when it's done.
        if app.flags().contains(gio::ApplicationFlags::IS_SERVICE) {
            hotkeys::start(app);
        }
    });
    app.connect_activate(|app| {
        present_main_window(app);
    });
    app.connect_command_line(glib::clone!(
        #[strong]
        invocations,
        move |app, cmdline| handle_command_line(app, cmdline, &invocations)
    ));

    let status = app.run();
    match invocations.local_status.get() {
        Some(local) => glib::ExitCode::from(local),
        None => status,
    }
}

fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "tidepool=info,tidepool_capture=info,tidepool_core=info".into());
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .init();
}

/// `text` with any NUL replaced, so it can be passed to GLib, which panics on a string containing
/// one. Error messages can quote a server's response, which might.
pub fn glib_text(text: &str) -> String {
    text.replace('\0', "\u{FFFD}")
}

fn present_main_window(app: &adw::Application) -> TidepoolWindow {
    let window = app
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<TidepoolWindow>().ok())
        .unwrap_or_else(|| TidepoolWindow::new(app));
    window.present();
    hotkeys::start_under(app, window.upcast_ref());
    window
}

/// Opens Preferences over the main window, unless they're open already.
fn show_preferences(app: &adw::Application) {
    let window = present_main_window(app);
    let open = window
        .visible_dialog()
        .is_some_and(|dialog| dialog.is::<TidepoolPreferences>());
    if !open {
        TidepoolPreferences::new().present(Some(&window));
    }
}

/// Opens the About dialog, with Tidepool's version, over the main window.
fn show_about(app: &adw::Application) {
    let window = present_main_window(app);
    let dialog = adw::AboutDialog::builder()
        .application_name("Tidepool")
        .application_icon(APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .website(env!("CARGO_PKG_REPOSITORY"))
        .issue_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/issues"))
        .license_type(gtk::License::Gpl30)
        .build();
    make_legal_text_unselectable(&dialog);
    dialog.present(Some(&window));
}

/// libadwaita makes the text on the About dialog's Legal page selectable, so it takes the focus
/// when the page opens and shows a text cursor, as if it could be edited. Its link still works
/// once it isn't selectable. If a later libadwaita lays the dialog out differently, the text
/// stays as it was.
fn make_legal_text_unselectable(dialog: &adw::AboutDialog) {
    let Some(legal) = dialog
        .child()
        .and_downcast::<adw::ToastOverlay>()
        .and_then(|overlay| overlay.child())
        .and_downcast::<adw::NavigationView>()
        .and_then(|view| view.find_page("legal"))
    else {
        return;
    };
    let mut widgets = vec![legal.upcast::<gtk::Widget>()];
    while let Some(widget) = widgets.pop() {
        if let Some(label) = widget.downcast_ref::<gtk::Label>() {
            label.set_selectable(false);
        }
        let mut child = widget.first_child();
        while let Some(widget) = child {
            child = widget.next_sibling();
            widgets.push(widget);
        }
    }
}

/// What a `tidepool capture` command does: what a workflow that saves and copies would, changed by
/// the command's flags.
fn capture_options(
    mode: &CaptureMode,
    upload: bool,
    notify: Option<bool>,
    delay: u32,
    general: &General,
) -> capture::Options {
    let (mode, confirm) = match mode {
        CaptureMode::Region {
            confirm,
            no_confirm,
        } => (
            workflow::CaptureMode::Region,
            cli::choice(*confirm, *no_confirm),
        ),
        CaptureMode::Desktop => (workflow::CaptureMode::Desktop, None),
        CaptureMode::Monitor => (workflow::CaptureMode::Monitor, None),
        CaptureMode::Window => (workflow::CaptureMode::Window, None),
    };
    let workflow = Workflow {
        mode,
        confirm,
        delay,
        upload,
        copy: if upload { ToCopy::Link } else { ToCopy::Image },
        ..Workflow::new("")
    };
    let mut options = capture::Options::for_workflow(&workflow, general);
    match notify {
        Some(true) => options.notify = notify::When::Always,
        Some(false) => options.notify = notify::When::Never,
        None => {}
    }
    options
}

fn handle_command_line(
    app: &adw::Application,
    cmdline: &gio::ApplicationCommandLine,
    invocations: &Rc<Invocations>,
) -> glib::ExitCode {
    let cli = match Cli::try_parse_from(cmdline.arguments()) {
        Ok(cli) => cli,
        Err(err) => {
            let message = err.render().to_string();
            if err.use_stderr() {
                cmdline.printerr_literal(&message);
            } else {
                cmdline.print_literal(&message);
            }
            return glib::ExitCode::from(u8::try_from(err.exit_code()).unwrap_or(2));
        }
    };

    let options = match cli.command {
        None => {
            app.activate();
            return glib::ExitCode::SUCCESS;
        }
        Some(Command::Secret { .. } | Command::Uploader { .. }) => {
            // Handled in `main` before a command line can be forwarded.
            cmdline.printerr_literal("tidepool: secret and uploader commands can't be forwarded\n");
            return glib::ExitCode::FAILURE;
        }
        // Settings are read for each capture, so changes made in Preferences apply straight away.
        Some(Command::Capture {
            upload,
            notify,
            no_notify,
            delay,
            mode,
        }) => {
            let (general, invalid) = config_file::general();
            if let Some(invalid) = invalid {
                cmdline.printerr_literal(&glib_text(&format!(
                    "tidepool: {invalid}; using the default settings\n"
                )));
            }
            let notify = cli::choice(notify, no_notify);
            capture_options(&mode, upload, notify, delay, &general)
        }
        Some(Command::Run { workflow }) => match capture::Options::for_workflow_called(&workflow) {
            Ok(options) => options,
            Err(err) => {
                cmdline.printerr_literal(&glib_text(&format!("tidepool: {err:#}\n")));
                return glib::ExitCode::FAILURE;
            }
        },
    };
    let Some(capturing) = Capturing::begin() else {
        cmdline.printerr_literal("tidepool: a capture is already in progress\n");
        return glib::ExitCode::FAILURE;
    };
    let is_remote = cmdline.is_remote();
    let invocations = invocations.clone();
    capture::run_for_command_line(app, cmdline, options, capturing, move |status| {
        if !is_remote {
            invocations.local_status.set(Some(status));
        }
    });
    glib::ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::{capture::Mode, notify::When, selector::CaptureOn};

    #[test]
    fn the_name_to_be_answered_on_comes_from_the_unique_name() {
        let name = command_line_name(":1.202");
        assert_eq!(name, "io.github.jdoiron94.Tidepool.CommandLine.c1_202");
        assert!(gio::dbus_is_name(&name) && !gio::dbus_is_unique_name(&name));
    }

    #[test]
    fn capture_flags_win_over_preferences() {
        let quiet = General {
            notifications: false,
            confirm_region: true,
            ..General::default()
        };
        let region = |confirm, no_confirm| CaptureMode::Region {
            confirm,
            no_confirm,
        };
        let options = capture_options(&region(false, false), false, None, 0, &quiet);
        assert_eq!(options.mode, Mode::Region(CaptureOn::Enter));
        assert_eq!(options.notify, When::Never);
        assert_eq!(options.copy, ToCopy::Image);
        assert!(options.save_folder.is_some());

        let options = capture_options(&region(false, true), true, Some(true), 5, &quiet);
        assert_eq!(options.mode, Mode::Region(CaptureOn::Release));
        assert_eq!(options.notify, When::Always);
        assert_eq!(options.copy, ToCopy::Link);
        assert_eq!(options.delay, Duration::from_secs(5));
    }

    #[test]
    fn workflows_without_a_notification_still_report_problems() {
        let loud = General::default();
        let quiet = General {
            notifications: false,
            ..General::default()
        };
        let workflow = |notify, save| Workflow {
            notify,
            save,
            ..Workflow::new("x")
        };
        let when = |workflow, general| capture::Options::for_workflow(&workflow, general).notify;
        assert_eq!(when(workflow(true, true), &loud), When::Always);
        assert_eq!(when(workflow(false, true), &loud), When::Problems);
        assert_eq!(when(workflow(true, true), &quiet), When::Never);
        let unsaved = capture::Options::for_workflow(&workflow(true, false), &loud);
        assert_eq!(unsaved.save_folder, None);
    }

    #[test]
    fn only_one_capture_is_taken_at_a_time() {
        let first = Capturing::begin().unwrap();
        assert!(Capturing::begin().is_none());
        // Being refused doesn't end the first one's turn.
        assert!(Capturing::begin().is_none());
        drop(first);
        assert!(Capturing::begin().is_some());
    }
}
