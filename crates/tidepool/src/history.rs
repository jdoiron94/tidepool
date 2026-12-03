//! The capture history (ADR-0013), kept in `~/.local/share/tidepool/history.sqlite`.
//!
//! The database is only used on worker threads. Changes are announced on the main thread through
//! [`connect_changed`], so an open history window can follow them.

use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
};

use anyhow::Context as _;
use gtk::glib;
use tidepool_core::{
    history::{History, NewCapture},
    upload::Success,
};

use crate::runtime::runtime;

/// Where the history is kept: `~/.local/share/tidepool/history.sqlite` unless `XDG_DATA_HOME`
/// says otherwise.
pub fn path() -> PathBuf {
    glib::user_data_dir()
        .join("tidepool")
        .join("history.sqlite")
}

/// A change to the history, made by this process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    Added(i64),
    Updated(i64),
    Removed(i64),
    Cleared,
}

/// A capture to add to the history.
#[derive(Debug)]
pub struct Captured {
    /// When it was taken, in seconds since the Unix epoch.
    pub taken_at: i64,
    pub mode: &'static str,
    pub width: u32,
    pub height: u32,
    pub path: PathBuf,
    pub thumbnail: Option<Vec<u8>>,
}

/// The open history, shared by the worker threads.
static HISTORY: Mutex<Option<History>> = Mutex::new(None);

type Listener = Box<dyn Fn(Change) -> glib::ControlFlow>;

thread_local! {
    static LISTENERS: RefCell<Vec<Listener>> = const { RefCell::new(Vec::new()) };
}

/// Runs `work` on the history on a worker thread, opening the history first if it isn't open.
pub async fn with<T: Send + 'static>(
    work: impl FnOnce(&History) -> anyhow::Result<T> + Send + 'static,
) -> anyhow::Result<T> {
    let path = path();
    runtime()
        .spawn_blocking(move || {
            let mut history = HISTORY.lock().unwrap_or_else(PoisonError::into_inner);
            let history = match &mut *history {
                Some(history) => history,
                none => none.insert(
                    History::open(&path)
                        .with_context(|| format!("could not open {}", path.display()))?,
                ),
            };
            work(history)
        })
        .await?
}

/// Calls `listener` on the main thread after each change to the history, until it returns
/// [`glib::ControlFlow::Break`].
pub fn connect_changed(listener: impl Fn(Change) -> glib::ControlFlow + 'static) {
    LISTENERS.with(|listeners| listeners.borrow_mut().push(Box::new(listener)));
}

/// Tells the listeners about `change`. Must be called on the main thread.
pub fn changed(change: Change) {
    LISTENERS.with(|listeners| {
        // Taken out while they run, so a listener can add another.
        let current = std::mem::take(&mut *listeners.borrow_mut());
        let mut kept: Vec<Listener> = current
            .into_iter()
            .filter(|listener| listener(change).is_continue())
            .collect();
        let mut listeners = listeners.borrow_mut();
        kept.append(&mut listeners);
        *listeners = kept;
    });
}

/// Adds a capture to the history and returns its id. A history that can't be written doesn't
/// stop the capture, so a failure is only logged.
pub async fn add(captured: Captured) -> Option<i64> {
    let added = with(move |history| {
        Ok(history.add(&NewCapture {
            taken_at: captured.taken_at,
            mode: captured.mode,
            width: captured.width,
            height: captured.height,
            path: &captured.path,
            thumbnail: captured.thumbnail.as_deref(),
        })?)
    })
    .await;
    match added {
        Ok(id) => {
            changed(Change::Added(id));
            Some(id)
        }
        Err(err) => {
            tracing::warn!("could not add the capture to the history: {err:#}");
            None
        }
    }
}

/// Records how uploading capture `id` went.
pub async fn record_upload(id: i64, result: Result<&Success, &str>) {
    let result = result.cloned().map_err(ToOwned::to_owned);
    let recorded = with(move |history| {
        Ok(match &result {
            Ok(success) => history.record_upload(id, success)?,
            Err(error) => history.record_upload_failure(id, error)?,
        })
    })
    .await;
    match recorded {
        Ok(true) => changed(Change::Updated(id)),
        // Removed from the history while it was uploading.
        Ok(false) => {}
        Err(err) => tracing::warn!("could not record the upload in the history: {err:#}"),
    }
}

/// The newest capture in the history saved at `path`.
pub async fn latest_at(path: &Path) -> Option<i64> {
    let path = path.to_owned();
    with(move |history| Ok(history.latest_at(&path)?))
        .await
        .inspect_err(|err| tracing::warn!("could not read the history: {err:#}"))
        .ok()
        .flatten()
}
