mod capture;
mod cli;
mod clipboard;
mod flash;
mod notify;
mod runtime;
mod secret;
mod selector;
mod upload;
mod uploaders;
mod window;

use std::{cell::Cell, rc::Rc};

use adw::prelude::*;
use clap::Parser as _;
use gtk::{gio, glib};

use crate::{
    cli::{CaptureMode, Cli, Command},
    selector::CaptureOn,
    window::TidepoolWindow,
};

const APP_ID: &str = "io.github.jdoiron94.Tidepool";

/// State shared by command-line invocations handled in this process.
#[derive(Default)]
struct Invocations {
    capturing: Cell<bool>,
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

    // Command lines are handled by the primary instance, so a command run while Tidepool is
    // already running is forwarded to it (ADR-0002).
    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    let invocations = Rc::new(Invocations::default());

    notify::install_actions(&app);
    app.connect_activate(present_main_window);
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

fn present_main_window(app: &adw::Application) {
    let window = app
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<TidepoolWindow>().ok())
        .unwrap_or_else(|| TidepoolWindow::new(app));
    window.present();
}

fn capture_mode(mode: CaptureMode) -> capture::Mode {
    match mode {
        CaptureMode::Region { confirm: false } => capture::Mode::Region(CaptureOn::Release),
        CaptureMode::Region { confirm: true } => capture::Mode::Region(CaptureOn::Enter),
        CaptureMode::Desktop => capture::Mode::Desktop,
        CaptureMode::Monitor => capture::Mode::Monitor,
        CaptureMode::Window => capture::Mode::Window,
    }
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

    match cli.command {
        None => {
            app.activate();
            glib::ExitCode::SUCCESS
        }
        Some(Command::Secret { .. } | Command::Uploader { .. }) => {
            // Handled in `main` before a command line can be forwarded.
            cmdline.printerr_literal("tidepool: secret and uploader commands can't be forwarded\n");
            glib::ExitCode::FAILURE
        }
        Some(Command::Capture {
            upload,
            no_notify,
            mode,
        }) => {
            if invocations.capturing.replace(true) {
                cmdline.printerr_literal("tidepool: a capture is already in progress\n");
                return glib::ExitCode::FAILURE;
            }
            let is_remote = cmdline.is_remote();
            let invocations = invocations.clone();
            let options = capture::Options {
                upload,
                notify: !no_notify,
            };
            capture::run_for_command_line(
                app,
                cmdline,
                capture_mode(mode),
                options,
                move |status| {
                    invocations.capturing.set(false);
                    if !is_remote {
                        invocations.local_status.set(Some(status));
                    }
                },
            );
            glib::ExitCode::SUCCESS
        }
    }
}
