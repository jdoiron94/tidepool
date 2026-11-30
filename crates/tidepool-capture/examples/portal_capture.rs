//! Captures the desktop, or with `--window` a window picked in the desktop's picker, through the
//! portal backend and reports the result, optionally saving the capture as a PNG.
//!
//! ```sh
//! RUST_LOG=tidepool_capture=debug cargo run -p tidepool-capture --example portal_capture [--window] [out.png]
//! ```

use std::time::Instant;

use tidepool_capture::{CaptureBackend, PortalBackend};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let mut args: Vec<_> = std::env::args_os().skip(1).collect();
    let window = args.first().is_some_and(|arg| arg == "--window");
    if window {
        args.remove(0);
    }

    let backend = PortalBackend::new();
    let started = Instant::now();
    let image = if window {
        backend.capture_window().await?
    } else {
        backend.capture_desktop().await?.image
    };
    println!(
        "{} captured {}x{} in {:?}",
        backend.name(),
        image.width(),
        image.height(),
        started.elapsed()
    );
    if let Some(path) = args.first() {
        image.save(path)?;
        println!("saved to {}", std::path::Path::new(path).display());
    }
    Ok(())
}
