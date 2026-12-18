//! The capture history (ADR-0013), kept in `~/.local/share/tidepool/history.sqlite`.
//!
//! The database is only used on worker threads. Changes are announced on the main thread through
//! [`connect_changed`], so an open history window can follow them.

use std::{
    cell::RefCell,
    os::unix::fs::DirBuilderExt as _,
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

/// Where the images of captures that weren't saved anywhere else are kept, so they can still be
/// opened, copied and uploaded (ADR-0014).
fn captures_folder() -> PathBuf {
    glib::user_data_dir().join("tidepool").join("captures")
}

/// Whether the capture at `path` is only kept in the history, and so goes when its entry does.
pub fn keeps(path: &Path) -> bool {
    path.parent() == Some(&captures_folder())
}

/// The folder for captures that aren't saved anywhere else, created if it isn't there. Like the
/// history, only the user can read it.
pub fn create_captures_folder() -> anyhow::Result<PathBuf> {
    let folder = captures_folder();
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)
        .with_context(|| format!("could not create {}", folder.display()))?;
    Ok(folder)
}

/// Deletes the image at `path` if it was only kept in the history.
fn delete_kept(path: &Path) {
    if keeps(path)
        && let Err(err) = std::fs::remove_file(path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %err, "could not delete a capture's image");
    }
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

/// Removes capture `id`, saved at `path`, from the history, along with its image if that was only
/// kept there.
pub async fn remove(id: i64, path: PathBuf) -> anyhow::Result<()> {
    with(move |history| {
        history.remove(id)?;
        delete_kept(&path);
        Ok(())
    })
    .await?;
    changed(Change::Removed(id));
    Ok(())
}

/// Removes every capture from the history, along with the images that were only kept there.
pub async fn clear() -> anyhow::Result<()> {
    with(|history| {
        let entries = history.entries()?;
        history.clear()?;
        for entry in entries {
            delete_kept(&entry.path);
        }
        Ok(())
    })
    .await?;
    changed(Change::Cleared);
    Ok(())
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
