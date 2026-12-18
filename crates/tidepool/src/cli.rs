//! The command line. The same binary is the app and its CLI (ADR-0002): a command run while
//! Tidepool is already running is forwarded to the running instance.

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use tidepool_core::workflow::MAX_DELAY;

#[derive(Debug, Parser, PartialEq)]
#[command(name = "tidepool", version, about = "Screenshots for Wayland")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum Command {
    /// Take a screenshot. It's copied to the clipboard and saved to ~/Pictures/Tidepool, or to
    /// the folder chosen in Preferences.
    Capture {
        /// Also upload the capture, and copy its link instead of the image. Uploaders are set up
        /// in Preferences or ~/.config/tidepool/config.toml.
        #[arg(long, global = true)]
        upload: bool,
        /// Show a desktop notification when the capture is done, whatever Preferences say.
        #[arg(long, global = true, overrides_with = "no_notify")]
        notify: bool,
        /// Don't show a desktop notification when the capture is done, whatever Preferences say.
        #[arg(long, global = true, overrides_with = "notify")]
        no_notify: bool,
        /// Wait this many seconds first.
        #[arg(
            long,
            global = true,
            value_name = "SECONDS",
            default_value_t = 0,
            value_parser = clap::value_parser!(u32).range(0..=i64::from(MAX_DELAY))
        )]
        delay: u32,
        #[command(subcommand)]
        mode: CaptureMode,
    },
    /// Run a workflow: a capture and what's done with it, set up in Preferences. This is also the
    /// command to bind to a key on desktops without global shortcuts for apps.
    Run {
        /// The workflow's name, such as region-upload.
        workflow: String,
    },
    /// Store or remove a secret that uploaders refer to as {secret:NAME}. Secrets are kept in
    /// the system keyring, never in the config file.
    Secret {
        #[command(subcommand)]
        action: SecretAction,
    },
    /// Add uploaders to the config file.
    Uploader {
        #[command(subcommand)]
        action: UploaderAction,
    },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum UploaderAction {
    /// Import a ShareX custom uploader (.sxcu file) as an http uploader, tried after the
    /// uploaders already set up. Values that look like credentials, such as an Authorization
    /// header, are moved into the keyring.
    Import {
        /// The .sxcu file.
        file: PathBuf,
        /// What to call the uploader, instead of the name in the file.
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum SecretAction {
    /// Store a secret, typed without being shown or piped to standard input. Replaces any secret
    /// already stored under NAME.
    Set { name: String },
    /// Remove a secret.
    Remove { name: String },
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum CaptureMode {
    /// Select an area of the screen.
    ///
    /// The area is captured as soon as the mouse button is released, unless Preferences or
    /// --confirm say to wait for Enter.
    Region {
        /// Keep the selection after the mouse button is released, so it can be moved and resized,
        /// and capture it when Enter is pressed or it's double-clicked.
        #[arg(long, overrides_with = "no_confirm")]
        confirm: bool,
        /// Capture the area as soon as the mouse button is released, whatever Preferences say.
        #[arg(long, overrides_with = "confirm")]
        no_confirm: bool,
    },
    /// Capture every monitor as one image.
    Desktop,
    /// Capture the monitor under the pointer.
    Monitor,
    /// Pick a window to capture.
    ///
    /// On GNOME the window is picked in the desktop's screen-sharing dialog.
    Window,
}

/// What a pair of flags such as --notify and --no-notify chose, if either was given. The last one
/// given wins.
pub fn choice(yes: bool, no: bool) -> Option<bool> {
    match (yes, no) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn definition_is_valid() {
        Cli::command().debug_assert();
    }

    #[test]
    fn no_arguments_opens_the_app() {
        assert_eq!(Cli::try_parse_from(["tidepool"]).unwrap().command, None);
    }

    /// The parts of a capture command: whether to upload, the notification choice and the mode.
    fn capture(args: &[&str]) -> (bool, Option<bool>, CaptureMode) {
        let cli = Cli::try_parse_from([&["tidepool", "capture"], args].concat()).unwrap();
        match cli.command {
            Some(Command::Capture {
                upload,
                notify,
                no_notify,
                mode,
                ..
            }) => (upload, choice(notify, no_notify), mode),
            other => panic!("{other:?}"),
        }
    }

    fn region(confirm: Option<bool>) -> CaptureMode {
        CaptureMode::Region {
            confirm: confirm == Some(true),
            no_confirm: confirm == Some(false),
        }
    }

    #[test]
    fn region_capture_follows_preferences_unless_told() {
        assert_eq!(capture(&["region"]), (false, None, region(None)));
        assert_eq!(capture(&["region", "--confirm"]).2, region(Some(true)));
        assert_eq!(capture(&["region", "--no-confirm"]).2, region(Some(false)));
        assert_eq!(
            capture(&["region", "--confirm", "--no-confirm"]).2,
            region(Some(false))
        );
    }

    #[test]
    fn upload_goes_before_or_after_the_mode() {
        let expected = (true, None, CaptureMode::Window);
        assert_eq!(capture(&["--upload", "window"]), expected);
        assert_eq!(capture(&["window", "--upload"]), expected);
    }

    #[test]
    fn notifications_follow_preferences_unless_told() {
        assert_eq!(capture(&["desktop"]).1, None);
        assert_eq!(capture(&["desktop", "--no-notify"]).1, Some(false));
        assert_eq!(capture(&["--notify", "desktop"]).1, Some(true));
        assert_eq!(
            capture(&["desktop", "--no-notify", "--notify"]).1,
            Some(true)
        );
    }

    #[test]
    fn captures_can_wait() {
        let delay = |args: &[&str]| {
            let cli = Cli::try_parse_from([&["tidepool", "capture"], args].concat())?;
            match cli.command {
                Some(Command::Capture { delay, .. }) => Ok(delay),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(delay(&["region"]).unwrap(), 0);
        assert_eq!(delay(&["region", "--delay", "5"]).unwrap(), 5);
        assert_eq!(delay(&["--delay=60", "window"]).unwrap(), 60);
        let too_long: Result<u32, clap::Error> = delay(&["region", "--delay", "61"]);
        assert!(too_long.is_err());
    }

    #[test]
    fn workflows_are_run_by_name() {
        let run = |args: &[&str]| Cli::try_parse_from([&["tidepool", "run"], args].concat());
        assert_eq!(
            run(&["two words"]).unwrap().command,
            Some(Command::Run {
                workflow: "two words".to_owned()
            })
        );
        assert!(run(&[]).is_err());
        assert!(run(&["two", "words"]).is_err());
    }

    #[test]
    fn parses_uploader_import() {
        let cli = Cli::try_parse_from([
            "tidepool",
            "uploader",
            "import",
            "host.sxcu",
            "--name",
            "Mine",
        ])
        .unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Uploader {
                action: UploaderAction::Import {
                    file: PathBuf::from("host.sxcu"),
                    name: Some("Mine".to_owned()),
                }
            })
        );
    }

    #[test]
    fn parses_secret_commands() {
        let set = Cli::try_parse_from(["tidepool", "secret", "set", "host"]).unwrap();
        assert_eq!(
            set.command,
            Some(Command::Secret {
                action: SecretAction::Set {
                    name: "host".to_owned()
                }
            })
        );
        let remove = Cli::try_parse_from(["tidepool", "secret", "remove", "host"]).unwrap();
        assert_eq!(
            remove.command,
            Some(Command::Secret {
                action: SecretAction::Remove {
                    name: "host".to_owned()
                }
            })
        );
        assert!(Cli::try_parse_from(["tidepool", "secret", "set"]).is_err());
    }

    #[test]
    fn parses_desktop_monitor_and_window_capture() {
        for (name, mode) in [
            ("desktop", CaptureMode::Desktop),
            ("monitor", CaptureMode::Monitor),
            ("window", CaptureMode::Window),
        ] {
            assert_eq!(capture(&[name]), (false, None, mode));
        }
    }

    #[test]
    fn rejects_unknown_modes() {
        assert!(Cli::try_parse_from(["tidepool", "capture", "everything"]).is_err());
    }
}
