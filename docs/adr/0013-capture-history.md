# 13. Captures are kept in a SQLite history, shown in the main window

- Status: Accepted
- Date: 2026-12-02

## Context

A capture's link and deletion link were shown once, in the notification or on the command line, and then lost. [ADR-0006](0006-upload-fallback-chain.md) planned a history that keeps each upload's deletion link or key, and [the feature list](../features.md) a window to copy, open, upload and delete past captures again. [ADR-0007](0007-rust-gtk4-libadwaita.md) chose `rusqlite` with bundled SQLite for it.

Every capture is saved to a file, so the image is already on disk. The history is data Tidepool writes, not a setting, so it doesn't belong in the config file ([ADR-0011](0011-settings-window-edits-config-file.md)).

## Decision

- **The history is a SQLite database at `$XDG_DATA_HOME/tidepool/history.sqlite`**, usually `~/.local/share/tidepool/history.sqlite`. Its schema version is kept in SQLite's `user_version`, and Tidepool won't open a history written by a newer version.
- **Each capture adds an entry** with when and how it was taken, its size, where it was saved, a thumbnail and its upload: the uploader's name, the link and how to delete it, or why the last attempt failed. Retrying from a notification or uploading from the window updates the same entry.
- **The thumbnail is stored in the database, not the image.** It's a lossy WebP that fits in 320 × 200 pixels, about 10 KB, so a capture whose file was moved or deleted still shows. The file is the image. A workflow that doesn't save locally ([ADR-0003](0003-hotkeys-run-workflows.md)) will need the image kept in the history, as ADR-0006 says.
- **The main window shows the history**, newest first. Each capture shows its thumbnail, when it was taken, its mode and size, and its link, its file name or what went wrong. Its button copies the link, or the image if there's no link. Its menu copies either, opens the image or the link, shows the file, uploads it, deletes its upload and removes it from the history. Clear History is in the main menu.
- **Uploads are deleted the way the uploader allows.** An S3 upload records its object's key and address, and Delete Upload signs a `DELETE` with the uploader's current settings and secrets, after asking. If the uploader now points at a different bucket or service, so the key could name another object, Tidepool refuses. An HTTP host's deletion link opens in the browser. Tidepool only marks an upload deleted when it deleted it itself.
- **An upload that's still there can't be replaced.** Upload is offered for a capture that was never uploaded, whose upload failed or whose upload was deleted, so the history never loses the only way to delete an upload. For the same reason, removing a capture whose upload Tidepool could delete asks first.
- **Removing captures from the history leaves their files and uploads alone.**
  - Update 2026-12-17: workflows can now skip saving. Such a capture's image is kept in a folder next to the history, and goes when the capture is removed from it ([ADR-0014](0014-workflows-and-hotkeys.md)).
- **An upload from the window copies the link, but not the image if it fails.** Copying the image is a capture's fallback so that something useful is on the clipboard; someone uploading from the history asked for a link.
- **Only the user can read the history.** Its folder is created readable only by them, since the history holds thumbnails and deletion links. What's removed is overwritten in the file (`secure_delete`), and clearing the history also shrinks it.
- **A history that can't be written doesn't stop a capture.** The failure is logged and the capture is saved, copied and uploaded as usual.

## Options considered

- **A JSON or TOML file.** No dependency, but each change rewrites the whole file, thumbnails would be base64 text, and two processes writing at once could lose an entry.
- **Thumbnails in the cache folder, or the freedesktop thumbnail cache.** Clearing the cache would leave the history without them, and file managers already make thumbnails of the saved files for themselves.
- **Keeping each image in the database.** Every capture is saved, so this would double the disk space captures take.
- **Several uploads per capture.** More faithful, but the window would need a list of uploads in each row. Deleting the upload first, then uploading again, covers the need.
- **Deleting HTTP uploads by requesting the deletion link.** Many hosts' deletion links are pages with a confirmation button, so a request might do nothing while Tidepool reported the upload deleted.

## Consequences

- Building Tidepool compiles SQLite from source, with the same C compiler libwebp needs (ADR-0012).
- The history grows until captures are removed from it: there's no limit or automatic clean-up yet.
- An open history window follows changes made by the running instance, which takes every capture (ADR-0002), but not changes made to the database by another process.
- Deleting an S3 upload needs the uploader that made it to still be set up, under the same name and bucket, with credentials allowed to delete objects.
