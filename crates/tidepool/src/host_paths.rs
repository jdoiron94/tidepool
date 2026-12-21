//! The paths to show for files the document portal shares with the Flatpak (ADR-0015).
//!
//! A save folder the sandbox can't reach is shared with it once it's chosen, and reached under a
//! path like `/run/user/1000/doc/5434dcf5/Shots`. Captures are saved there, but the folder the
//! user chose was `~/Shots`, so that's the path Preferences, the history and the CLI show: the
//! document portal gives it back (`GetHostPaths`). Any other path, and any the portal doesn't
//! give back, is shown as it is.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Component, Path, PathBuf},
    rc::Rc,
};

use ashpd::documents::{DocumentID, Documents};
use gtk::glib;
use tokio::sync::OnceCell;

use crate::runtime::runtime;

thread_local! {
    /// Each document asked about, by its ID: the shared file or folder's own path, or `None` if
    /// the portal didn't give one. A document's path doesn't change, so each is asked about once.
    static ASKED: RefCell<HashMap<String, Rc<OnceCell<Option<PathBuf>>>>> = RefCell::default();
}

/// A path in one of the document portal's documents.
#[derive(Debug, PartialEq)]
struct InDocument {
    id: String,
    /// The rest of the path, from the shared file or folder.
    rest: PathBuf,
}

/// Where the sandbox reaches the document portal's files.
fn mount() -> PathBuf {
    glib::user_runtime_dir().join("doc")
}

/// Where `path` is among the documents under `mount`: each is a shared file or folder, at
/// `<mount>/<id>/<its name>`.
fn in_document(path: &Path, mount: &Path) -> Option<InDocument> {
    let mut components = path.strip_prefix(mount).ok()?.components();
    let (Some(Component::Normal(id)), Some(Component::Normal(_))) =
        (components.next(), components.next())
    else {
        return None;
    };
    Some(InDocument {
        id: id.to_str()?.to_owned(),
        rest: components.as_path().to_owned(),
    })
}

/// The path `rest` leads to from a shared file or folder whose own path is `own`.
fn from_own(own: &Path, rest: &Path) -> PathBuf {
    match rest.as_os_str().is_empty() {
        true => own.to_owned(),
        false => own.join(rest),
    }
}

/// The path to show for `path`, from what the portal has said so far.
pub fn shown(path: &Path) -> PathBuf {
    in_document(path, &mount())
        .and_then(|document| {
            let own = ASKED.with_borrow(|asked| asked.get(&document.id)?.get()?.clone())?;
            Some(from_own(&own, &document.rest))
        })
        .unwrap_or_else(|| path.to_owned())
}

/// Whether `path` is in a document the portal hasn't answered for yet.
pub fn unasked(path: &Path) -> bool {
    in_document(path, &mount()).is_some_and(|document| {
        ASKED.with_borrow(|asked| asked.get(&document.id).is_none_or(|own| !own.initialized()))
    })
}

/// Asks the portal for the own path of the document `path` is in, unless it has been asked
/// already, and waits for its answer. True if this call learned the path, so anything that shows
/// a path in that document should show it again.
pub async fn learn(path: &Path) -> bool {
    let Some(document) = in_document(path, &mount()) else {
        return false;
    };
    let answer =
        ASKED.with_borrow_mut(|asked| Rc::clone(asked.entry(document.id.clone()).or_default()));
    let mut learned = false;
    let learning = &mut learned;
    answer
        .get_or_init(|| async move {
            let own = ask(document.id).await;
            *learning = own.is_some();
            own
        })
        .await;
    learned
}

/// The path to show for `path`, asking the portal first if it hasn't been asked.
pub async fn find(path: &Path) -> PathBuf {
    learn(path).await;
    shown(path)
}

/// The own path of document `id`, if the portal gives it. Portals before version 5 of the
/// interface can't.
async fn ask(id: String) -> Option<PathBuf> {
    let asking = runtime().spawn({
        let id = id.clone();
        async move {
            let documents = Documents::new().await?;
            let id = DocumentID::from(id);
            let mut paths = documents.host_paths(std::slice::from_ref(&id)).await?;
            anyhow::Ok(paths.remove(&id))
        }
    });
    match asking.await {
        Ok(Ok(Some(own))) => Some(own.as_ref().to_owned()),
        Ok(Ok(None)) => {
            tracing::debug!(%id, "the document portal gave no path for a document");
            None
        }
        Ok(Err(err)) => {
            tracing::debug!(%id, "could not ask the document portal for a path: {err:#}");
            None
        }
        Err(err) => {
            tracing::warn!(%id, %err, "asking the document portal for a path failed");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNT: &str = "/run/user/1000/doc";

    fn in_doc(path: &str) -> Option<InDocument> {
        in_document(Path::new(path), Path::new(MOUNT))
    }

    #[test]
    fn paths_in_a_document_name_it_and_the_rest() {
        assert_eq!(
            in_doc("/run/user/1000/doc/5434dcf5/Shots"),
            Some(InDocument {
                id: "5434dcf5".to_owned(),
                rest: PathBuf::new(),
            })
        );
        assert_eq!(
            in_doc("/run/user/1000/doc/5434dcf5/Shots/2026/a.png"),
            Some(InDocument {
                id: "5434dcf5".to_owned(),
                rest: PathBuf::from("2026/a.png"),
            })
        );
    }

    #[test]
    fn other_paths_arent_in_a_document() {
        assert_eq!(in_doc("/home/me/Pictures/Tidepool/a.png"), None);
        assert_eq!(in_doc("/run/user/1000/docs/5434dcf5/Shots"), None);
        // The portal's own folder, and a document's folder, aren't shared files.
        assert_eq!(in_doc("/run/user/1000/doc"), None);
        assert_eq!(in_doc("/run/user/1000/doc/5434dcf5"), None);
    }

    #[test]
    fn the_rest_follows_the_own_path() {
        let own = Path::new("/home/me/Shots");
        assert_eq!(from_own(own, Path::new("")), own);
        assert_eq!(
            from_own(own, Path::new("2026/a.png")),
            Path::new("/home/me/Shots/2026/a.png")
        );
    }

    #[test]
    fn paths_outside_documents_are_shown_as_they_are() {
        let path = Path::new("/home/me/Pictures/Tidepool/a.png");
        assert!(!unasked(path));
        assert_eq!(shown(path), path);
    }
}
