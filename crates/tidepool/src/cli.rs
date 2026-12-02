//! The command line. The same binary is the app and its CLI (ADR-0002): a command run while
//! Tidepool is already running is forwarded to the running instance.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser, PartialEq)]
#[command(name = "tidepool", version, about = "Screenshots for Wayland")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand, PartialEq)]
pub enum Command {
    /// Take a screenshot.
    Capture {
        /// Also upload the capture, and copy its link instead of the image. Uploaders are set up
        /// in ~/.config/tidepool/config.toml.
        #[arg(long, global = true)]
        upload: bool,
        /// Don't show a desktop notification when the capture is done.
        #[arg(long, global = true)]
        no_notify: bool,
        #[command(subcommand)]
        mode: CaptureMode,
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
    /// Select an area of the screen, copy it to the clipboard and save it to
    /// ~/Pictures/Tidepool.
    ///
    /// The area is captured as soon as the mouse button is released, unless --confirm is given.
    Region {
        /// Keep the selection after the mouse button is released, so it can be moved and resized,
        /// and capture it when Enter is pressed or it's double-clicked.
        #[arg(long)]
        confirm: bool,
    },
    /// Capture every monitor as one image, copy it to the clipboard and save it to
    /// ~/Pictures/Tidepool.
    Desktop,
    /// Capture the monitor under the pointer, copy it to the clipboard and save it to
    /// ~/Pictures/Tidepool.
    Monitor,
    /// Pick a window, copy it to the clipboard and save it to ~/Pictures/Tidepool.
    ///
    /// On GNOME the window is picked in the desktop's screen-sharing dialog.
    Window,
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

    #[test]
    fn region_capture_defaults_to_capturing_on_release() {
        let cli = Cli::try_parse_from(["/usr/bin/tidepool", "capture", "region"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Capture {
                upload: false,
                no_notify: false,
                mode: CaptureMode::Region { confirm: false }
            })
        );
    }

    #[test]
    fn region_capture_can_wait_for_confirmation() {
        let cli = Cli::try_parse_from(["tidepool", "capture", "region", "--confirm"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Capture {
                upload: false,
                no_notify: false,
                mode: CaptureMode::Region { confirm: true }
            })
        );
    }

    #[test]
    fn upload_goes_before_or_after_the_mode() {
        for args in [
            ["tidepool", "capture", "--upload", "window"],
            ["tidepool", "capture", "window", "--upload"],
        ] {
            let cli = Cli::try_parse_from(args).unwrap();
            assert_eq!(
                cli.command,
                Some(Command::Capture {
                    upload: true,
                    no_notify: false,
                    mode: CaptureMode::Window
                })
            );
        }
    }

    #[test]
    fn notifications_can_be_turned_off() {
        let cli = Cli::try_parse_from(["tidepool", "capture", "desktop", "--no-notify"]).unwrap();
        assert_eq!(
            cli.command,
            Some(Command::Capture {
                upload: false,
                no_notify: true,
                mode: CaptureMode::Desktop
            })
        );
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
            let cli = Cli::try_parse_from(["tidepool", "capture", name]).unwrap();
            assert_eq!(
                cli.command,
                Some(Command::Capture {
                    upload: false,
                    no_notify: false,
                    mode
                })
            );
        }
    }

    #[test]
    fn rejects_unknown_modes() {
        assert!(Cli::try_parse_from(["tidepool", "capture", "everything"]).is_err());
    }
}
