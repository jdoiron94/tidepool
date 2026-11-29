//! The Tokio runtime for background work.
//!
//! GTK owns the main thread and runs the GLib main loop. Work that needs Tokio, such as the
//! portal's D-Bus calls, or that would block the UI, such as PNG encoding, is spawned on this
//! runtime and its `JoinHandle` awaited from the main loop.

use std::sync::OnceLock;

use tokio::runtime::Runtime;

pub fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("tidepool-worker")
            .enable_all()
            .build()
            .expect("failed to start the Tokio runtime")
    })
}
