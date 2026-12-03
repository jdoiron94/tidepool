//! Compiles the Blueprint UI files and bundles them into a GResource.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

const BLUEPRINTS: &[&str] = &["history-row.blp", "preferences.blp", "window.blp"];

fn main() {
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("cargo sets OUT_DIR"));
    let ui_dir = out_dir.join("ui");
    fs::create_dir_all(&ui_dir).expect("failed to create UI output directory");

    println!("cargo::rerun-if-changed=data/resources.gresource.xml");
    println!("cargo::rerun-if-changed=data/style.css");
    for blueprint in BLUEPRINTS {
        println!("cargo::rerun-if-changed=data/ui/{blueprint}");
    }

    let status = Command::new("blueprint-compiler")
        .arg("batch-compile")
        .arg(&ui_dir)
        .arg("data/ui")
        .args(BLUEPRINTS.iter().map(|b| format!("data/ui/{b}")))
        .status()
        .expect("failed to run blueprint-compiler; is it installed?");
    assert!(status.success(), "blueprint-compiler failed");

    glib_build_tools::compile_resources(
        &[ui_dir.as_path(), Path::new("data")],
        "data/resources.gresource.xml",
        "tidepool.gresource",
    );
}
