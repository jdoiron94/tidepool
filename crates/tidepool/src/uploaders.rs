//! `tidepool uploader`: adding uploaders to the config file.
//!
//! Like `tidepool secret`, these run in the process they're typed in rather than being forwarded
//! to a running instance, since an import may store secrets.

use std::path::Path;

use gtk::glib;

use crate::{
    cli::UploaderAction,
    config_file::{self, Naming},
    runtime::runtime,
};

pub fn run(action: UploaderAction) -> glib::ExitCode {
    let result = match action {
        UploaderAction::Import { file, name } => import(&file, name.as_deref()),
    };
    match result {
        Ok(()) => glib::ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("tidepool: {err:#}");
            glib::ExitCode::FAILURE
        }
    }
}

fn import(file: &Path, name: Option<&str>) -> anyhow::Result<()> {
    let imported =
        runtime().block_on(config_file::import(file.to_owned(), Naming::Exactly(name)))?;
    let order = match imported.after_others {
        true => "; it's tried after the uploaders already there",
        false => "",
    };
    eprintln!(
        "tidepool: added “{}” to {}{order}",
        imported.name,
        config_file::path().display()
    );
    for secret in &imported.secrets {
        let note = match secret.replaced {
            true => ", replacing the secret stored under that name",
            false => "",
        };
        eprintln!(
            "tidepool: moved {} into the keyring as “{}”{note}",
            secret.source, secret.name
        );
    }
    for ignored in &imported.ignored {
        eprintln!("tidepool: left out {ignored}");
    }
    Ok(())
}
