mod window;

use adw::prelude::*;
use gtk::{gio, glib};

use crate::window::TidepoolWindow;

const APP_ID: &str = "io.github.jdoiron94.Tidepool";

fn main() -> glib::ExitCode {
    gio::resources_register_include!("tidepool.gresource")
        .expect("failed to register bundled resources");

    let app = adw::Application::builder().application_id(APP_ID).build();
    app.connect_activate(|app| {
        TidepoolWindow::new(app).present();
    });
    app.run()
}
