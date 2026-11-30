//! The command line. The same binary is the app and its CLI (ADR-0002): a command run while
//! Tidepool is already running is forwarded to the running instance.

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
        #[command(subcommand)]
        mode: CaptureMode,
    },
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
                mode: CaptureMode::Region { confirm: true }
            })
        );
    }

    #[test]
    fn parses_desktop_monitor_and_window_capture() {
        for (name, mode) in [
            ("desktop", CaptureMode::Desktop),
            ("monitor", CaptureMode::Monitor),
            ("window", CaptureMode::Window),
        ] {
            let cli = Cli::try_parse_from(["tidepool", "capture", name]).unwrap();
            assert_eq!(cli.command, Some(Command::Capture { mode }));
        }
    }

    #[test]
    fn rejects_unknown_modes() {
        assert!(Cli::try_parse_from(["tidepool", "capture", "everything"]).is_err());
    }
}
