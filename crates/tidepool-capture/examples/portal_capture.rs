//! Captures the desktop through the portal backend and reports the result, optionally saving the
//! capture as a PNG.
//!
//! ```sh
//! RUST_LOG=tidepool_capture=debug cargo run -p tidepool-capture --example portal_capture [out.png]
//! ```

use std::time::Instant;

use tidepool_capture::{CaptureBackend, PortalBackend};

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();

    let backend = PortalBackend::new();
    let started = Instant::now();
    let desktop = backend.capture_desktop().await?;
    println!(
        "{} captured {}x{} in {:?}",
        backend.name(),
        desktop.image.width(),
        desktop.image.height(),
        started.elapsed()
    );
    if let Some(path) = std::env::args_os().nth(1) {
        desktop.image.save(&path)?;
        println!("saved to {}", std::path::Path::new(&path).display());
    }
    Ok(())
}
