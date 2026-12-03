//! The history of captures (ADR-0013): where each one was saved, a thumbnail, and how its upload
//! went, kept in a SQLite database in the user's data folder.

use std::{
    ffi::OsStr,
    os::unix::{ffi::OsStrExt as _, fs::DirBuilderExt as _},
    path::{Path, PathBuf},
    time::Duration,
};

use rusqlite::{Connection, OptionalExtension as _, Row, params};

use crate::upload::{Deletion, Success};

/// The schema this code reads and writes, kept in SQLite's `user_version`.
const SCHEMA_VERSION: i32 = 1;

const SCHEMA: &str = "
CREATE TABLE captures (
    -- AUTOINCREMENT so that an id is never reused, even after the newest entry is removed.
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    -- Seconds since the Unix epoch.
    taken_at INTEGER NOT NULL,
    mode TEXT NOT NULL,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    -- The saved file, as bytes, since paths needn't be UTF-8.
    path BLOB NOT NULL,
    thumbnail BLOB,
    uploader TEXT,
    url TEXT,
    deletion_link TEXT,
    object_key TEXT,
    object_address TEXT,
    upload_deleted INTEGER NOT NULL DEFAULT 0,
    upload_error TEXT
);
CREATE INDEX captures_by_path ON captures (path);
";

const COLUMNS: &str = "id, taken_at, mode, width, height, path, uploader, url, deletion_link, \
                       object_key, object_address, upload_deleted, upload_error";

#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    #[error("could not create {path}: {source}")]
    Create {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("the history database failed: {0}")]
    Database(#[from] rusqlite::Error),
    #[error(
        "the history was written by a newer version of Tidepool (schema {found}, and this \
         version knows up to {SCHEMA_VERSION})"
    )]
    TooNew { found: i32 },
}

/// The history database.
pub struct History {
    connection: Connection,
}

/// A capture to add to the history.
#[derive(Debug, Clone, Copy)]
pub struct NewCapture<'a> {
    /// When it was taken, in seconds since the Unix epoch.
    pub taken_at: i64,
    /// How: `region`, `window`, `monitor` or `desktop`.
    pub mode: &'a str,
    pub width: u32,
    pub height: u32,
    /// Where it was saved.
    pub path: &'a Path,
    pub thumbnail: Option<&'a [u8]>,
}

/// A capture in the history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    /// When it was taken, in seconds since the Unix epoch.
    pub taken_at: i64,
    pub mode: String,
    pub width: u32,
    pub height: u32,
    /// Where it was saved. The file may since have been moved or deleted.
    pub path: PathBuf,
    pub upload: Upload,
}

/// What happened to a capture's upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Upload {
    /// It wasn't uploaded.
    None,
    Uploaded {
        uploader: String,
        url: String,
        deletion: Option<Deletion>,
    },
    /// It was uploaded, then deleted from the host.
    Deleted { uploader: String, url: String },
    /// The last attempt to upload it failed.
    Failed { error: String },
}

impl Upload {
    /// The link to the upload, while it's there.
    pub fn url(&self) -> Option<&str> {
        match self {
            Self::Uploaded { url, .. } => Some(url),
            Self::None | Self::Deleted { .. } | Self::Failed { .. } => None,
        }
    }
}

impl History {
    /// Opens the history at `path`, creating it if there's none.
    pub fn open(path: &Path) -> Result<Self, HistoryError> {
        if let Some(dir) = path.parent() {
            // Only the user can read the history: it holds thumbnails and deletion links.
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)
                .map_err(|source| HistoryError::Create {
                    path: dir.to_owned(),
                    source,
                })?;
        }
        let connection = Connection::open(path)?;
        // Another Tidepool process may be writing, such as a second instance started by hand.
        connection.busy_timeout(Duration::from_secs(5))?;
        connection.pragma_update(None, "journal_mode", "WAL")?;
        Self::set_up(connection)
    }

    /// A history kept in memory, for tests.
    pub fn open_in_memory() -> Result<Self, HistoryError> {
        Self::set_up(Connection::open_in_memory()?)
    }

    fn set_up(connection: Connection) -> Result<Self, HistoryError> {
        // What's removed from the history is overwritten, not just marked free.
        connection.pragma_update(None, "secure_delete", true)?;
        let version: i32 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match version {
            0 => {
                connection.execute_batch(&format!(
                    "BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"
                ))?;
            }
            SCHEMA_VERSION => {}
            found => return Err(HistoryError::TooNew { found }),
        }
        Ok(Self { connection })
    }

    /// Adds a capture and returns its id.
    pub fn add(&self, capture: &NewCapture) -> Result<i64, HistoryError> {
        self.connection.execute(
            "INSERT INTO captures (taken_at, mode, width, height, path, thumbnail)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                capture.taken_at,
                capture.mode,
                capture.width,
                capture.height,
                capture.path.as_os_str().as_bytes(),
                capture.thumbnail,
            ],
        )?;
        Ok(self.connection.last_insert_rowid())
    }

    /// Records that capture `id` was uploaded. Returns whether there is such a capture.
    pub fn record_upload(&self, id: i64, success: &Success) -> Result<bool, HistoryError> {
        let (link, key, address) = match &success.uploaded.deletion {
            None => (None, None, None),
            Some(Deletion::Link(link)) => (Some(link.as_str()), None, None),
            Some(Deletion::Object { key, address }) => {
                (None, Some(key.as_str()), Some(address.as_str()))
            }
        };
        let changed = self.connection.execute(
            "UPDATE captures SET uploader = ?2, url = ?3, deletion_link = ?4, object_key = ?5,
                 object_address = ?6, upload_deleted = 0, upload_error = NULL
             WHERE id = ?1",
            params![
                id,
                success.uploader,
                success.uploaded.url,
                link,
                key,
                address
            ],
        )?;
        Ok(changed > 0)
    }

    /// Records that uploading capture `id` failed. An earlier upload that's still there is kept.
    pub fn record_upload_failure(&self, id: i64, error: &str) -> Result<bool, HistoryError> {
        let changed = self.connection.execute(
            "UPDATE captures SET upload_error = ?2 WHERE id = ?1",
            params![id, error],
        )?;
        Ok(changed > 0)
    }

    /// Records that capture `id`'s upload was deleted from the host.
    pub fn record_upload_deleted(&self, id: i64) -> Result<bool, HistoryError> {
        let changed = self.connection.execute(
            "UPDATE captures SET upload_deleted = 1, upload_error = NULL
             WHERE id = ?1 AND url IS NOT NULL",
            params![id],
        )?;
        Ok(changed > 0)
    }

    /// Every capture, newest first.
    pub fn entries(&self) -> Result<Vec<Entry>, HistoryError> {
        let mut statement = self.connection.prepare(&format!(
            "SELECT {COLUMNS} FROM captures ORDER BY taken_at DESC, id DESC"
        ))?;
        let entries = statement.query_map([], entry)?.collect::<Result<_, _>>()?;
        Ok(entries)
    }

    pub fn entry(&self, id: i64) -> Result<Option<Entry>, HistoryError> {
        Ok(self
            .connection
            .query_row(
                &format!("SELECT {COLUMNS} FROM captures WHERE id = ?1"),
                params![id],
                entry,
            )
            .optional()?)
    }

    /// The newest capture saved at `path`.
    pub fn latest_at(&self, path: &Path) -> Result<Option<i64>, HistoryError> {
        Ok(self
            .connection
            .query_row(
                "SELECT id FROM captures WHERE path = ?1 ORDER BY taken_at DESC, id DESC LIMIT 1",
                params![path.as_os_str().as_bytes()],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn thumbnail(&self, id: i64) -> Result<Option<Vec<u8>>, HistoryError> {
        Ok(self
            .connection
            .query_row(
                "SELECT thumbnail FROM captures WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    /// Removes capture `id` from the history. Its file stays. Returns whether it was there.
    pub fn remove(&self, id: i64) -> Result<bool, HistoryError> {
        let removed = self
            .connection
            .execute("DELETE FROM captures WHERE id = ?1", params![id])?;
        Ok(removed > 0)
    }

    /// Removes every capture from the history, and shrinks the database. The files stay.
    pub fn clear(&self) -> Result<(), HistoryError> {
        self.connection.execute("DELETE FROM captures", [])?;
        self.connection.execute_batch("VACUUM")?;
        Ok(())
    }
}

fn entry(row: &Row) -> rusqlite::Result<Entry> {
    let path: Vec<u8> = row.get("path")?;
    let uploader: Option<String> = row.get("uploader")?;
    let url: Option<String> = row.get("url")?;
    let error: Option<String> = row.get("upload_error")?;
    let deleted: bool = row.get("upload_deleted")?;
    let upload = match (uploader, url, error) {
        (Some(uploader), Some(url), _) if !deleted => {
            let link: Option<String> = row.get("deletion_link")?;
            let key: Option<String> = row.get("object_key")?;
            let address: Option<String> = row.get("object_address")?;
            let deletion = match (link, key, address) {
                (Some(link), _, _) => Some(Deletion::Link(link)),
                (None, Some(key), Some(address)) => Some(Deletion::Object { key, address }),
                _ => None,
            };
            Upload::Uploaded {
                uploader,
                url,
                deletion,
            }
        }
        (_, _, Some(error)) => Upload::Failed { error },
        (Some(uploader), Some(url), None) => Upload::Deleted { uploader, url },
        _ => Upload::None,
    };
    Ok(Entry {
        id: row.get("id")?,
        taken_at: row.get("taken_at")?,
        mode: row.get("mode")?,
        width: row.get("width")?,
        height: row.get("height")?,
        path: PathBuf::from(OsStr::from_bytes(&path)),
        upload,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upload::Uploaded;

    fn capture(path: &Path, taken_at: i64) -> NewCapture<'_> {
        NewCapture {
            taken_at,
            mode: "region",
            width: 640,
            height: 480,
            path,
            thumbnail: Some(b"thumb"),
        }
    }

    fn success(deletion: Option<Deletion>) -> Success {
        Success {
            uploader: "host".to_owned(),
            uploaded: Uploaded {
                url: "https://i.example/a.png".to_owned(),
                deletion,
            },
        }
    }

    fn upload(history: &History, id: i64) -> Upload {
        history.entry(id).unwrap().unwrap().upload
    }

    #[test]
    fn captures_are_listed_newest_first() {
        let history = History::open_in_memory().unwrap();
        let first = history.add(&capture(Path::new("/a.png"), 100)).unwrap();
        let second = history.add(&capture(Path::new("/b.png"), 200)).unwrap();
        // Taken in the same second as the second capture, but added after it.
        let third = history.add(&capture(Path::new("/c.png"), 200)).unwrap();

        let entries = history.entries().unwrap();
        let ids: Vec<i64> = entries.iter().map(|entry| entry.id).collect();
        assert_eq!(ids, [third, second, first]);
        assert_eq!(
            entries[2],
            Entry {
                id: first,
                taken_at: 100,
                mode: "region".to_owned(),
                width: 640,
                height: 480,
                path: PathBuf::from("/a.png"),
                upload: Upload::None,
            }
        );
        assert_eq!(
            history.thumbnail(first).unwrap().as_deref(),
            Some(&b"thumb"[..])
        );
    }

    #[test]
    fn uploads_failures_and_deletions_are_recorded() {
        let history = History::open_in_memory().unwrap();
        let id = history.add(&capture(Path::new("/a.png"), 100)).unwrap();

        assert!(history.record_upload_failure(id, "offline").unwrap());
        assert_eq!(
            upload(&history, id),
            Upload::Failed {
                error: "offline".to_owned()
            }
        );

        let object = Deletion::Object {
            key: "a.png".to_owned(),
            address: "https://s3.example/b/a.png".to_owned(),
        };
        assert!(
            history
                .record_upload(id, &success(Some(object.clone())))
                .unwrap()
        );
        assert_eq!(
            upload(&history, id),
            Upload::Uploaded {
                uploader: "host".to_owned(),
                url: "https://i.example/a.png".to_owned(),
                deletion: Some(object),
            }
        );

        // A later failure doesn't hide an upload that's still there.
        history.record_upload_failure(id, "offline").unwrap();
        assert!(matches!(upload(&history, id), Upload::Uploaded { .. }));

        assert!(history.record_upload_deleted(id).unwrap());
        assert_eq!(
            upload(&history, id),
            Upload::Deleted {
                uploader: "host".to_owned(),
                url: "https://i.example/a.png".to_owned(),
            }
        );

        let link = Deletion::Link("https://i.example/delete/x".to_owned());
        history
            .record_upload(id, &success(Some(link.clone())))
            .unwrap();
        assert_eq!(
            upload(&history, id),
            Upload::Uploaded {
                uploader: "host".to_owned(),
                url: "https://i.example/a.png".to_owned(),
                deletion: Some(link),
            }
        );
    }

    #[test]
    fn only_an_upload_can_be_marked_deleted() {
        let history = History::open_in_memory().unwrap();
        let id = history.add(&capture(Path::new("/a.png"), 100)).unwrap();
        assert!(!history.record_upload_deleted(id).unwrap());
        assert_eq!(upload(&history, id), Upload::None);
        assert!(!history.record_upload(id + 1, &success(None)).unwrap());
    }

    #[test]
    fn captures_are_found_by_path_even_if_it_isnt_utf8() {
        let history = History::open_in_memory().unwrap();
        let path = Path::new(OsStr::from_bytes(b"/shots/\xff.png"));
        history.add(&capture(path, 100)).unwrap();
        let newer = history.add(&capture(path, 200)).unwrap();
        history.add(&capture(Path::new("/other.png"), 300)).unwrap();

        assert_eq!(history.latest_at(path).unwrap(), Some(newer));
        assert_eq!(history.entry(newer).unwrap().unwrap().path, path);
        assert_eq!(history.latest_at(Path::new("/none.png")).unwrap(), None);
    }

    #[test]
    fn captures_can_be_removed_and_ids_are_not_reused() {
        let history = History::open_in_memory().unwrap();
        let first = history.add(&capture(Path::new("/a.png"), 100)).unwrap();
        let second = history.add(&capture(Path::new("/b.png"), 200)).unwrap();

        assert!(history.remove(second).unwrap());
        assert!(!history.remove(second).unwrap());
        let third = history.add(&capture(Path::new("/c.png"), 300)).unwrap();
        assert!(third > second);

        history.clear().unwrap();
        assert!(history.entries().unwrap().is_empty());
        assert_eq!(history.entry(first).unwrap(), None);
    }

    #[test]
    fn the_history_is_kept_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data/tidepool/history.sqlite");
        let id = {
            let history = History::open(&path).unwrap();
            history.add(&capture(Path::new("/a.png"), 100)).unwrap()
        };
        let history = History::open(&path).unwrap();
        assert_eq!(history.entries().unwrap()[0].id, id);
    }

    #[test]
    fn a_history_from_a_newer_version_isnt_touched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("history.sqlite");
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", 2)
            .unwrap();
        assert!(matches!(
            History::open(&path),
            Err(HistoryError::TooNew { found: 2 })
        ));
    }
}
