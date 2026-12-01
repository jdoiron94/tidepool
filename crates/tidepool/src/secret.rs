//! `tidepool secret`: storing and removing the secrets uploaders refer to as `{secret:name}`.
//!
//! These run in the process they're typed in rather than being forwarded to a running instance,
//! so the secret is read from the user's own terminal and never crosses D-Bus.

use std::io::{BufRead as _, Read as _};

use anyhow::Context as _;
use gtk::glib;
use rustix::termios::{self, LocalModes, OptionalActions};
use tidepool_core::secrets;

use crate::{cli::SecretAction, runtime::runtime};

pub fn run(action: SecretAction) -> glib::ExitCode {
    let result = match action {
        SecretAction::Set { name } => set(&name),
        SecretAction::Remove { name } => remove(&name),
    };
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tidepool: {err:#}");
            glib::ExitCode::FAILURE
        }
    }
}

fn set(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        secrets::is_valid_name(name),
        "`{name}` isn't a valid secret name: use letters, digits, `-`, `_` and `.`"
    );
    let value = read_secret(name)?;
    anyhow::ensure!(
        !value.is_empty(),
        "the secret is empty, so nothing was stored"
    );
    runtime().block_on(secrets::store(name, &value))?;
    eprintln!("tidepool: stored “{name}” in the keyring");
    Ok(())
}

fn remove(name: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        runtime().block_on(secrets::remove(name))?,
        "there's no secret named “{name}”"
    );
    eprintln!("tidepool: removed “{name}” from the keyring");
    Ok(())
}

/// Reads the secret from the terminal without showing it, or from standard input when it isn't a
/// terminal, such as `pass show host | tidepool secret set host`.
fn read_secret(name: &str) -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    let mut value = String::new();
    if termios::isatty(&stdin) {
        eprint!("Secret for “{name}”: ");
        let shown = termios::tcgetattr(&stdin).context("could not set up the terminal")?;
        let mut hidden = shown.clone();
        hidden.local_modes.remove(LocalModes::ECHO);
        termios::tcsetattr(&stdin, OptionalActions::Now, &hidden)
            .context("could not hide what's typed")?;
        let read = stdin.lock().read_line(&mut value);
        let _ = termios::tcsetattr(&stdin, OptionalActions::Now, &shown);
        eprintln!();
        read.context("could not read the secret")?;
    } else {
        stdin
            .lock()
            .read_to_string(&mut value)
            .context("could not read the secret")?;
    }
    Ok(value.trim_end_matches(['\r', '\n']).to_owned())
}
