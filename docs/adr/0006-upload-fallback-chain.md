# 6. Uploads use a prioritized fallback chain

- Status: Accepted
- Date: 2026-11-29

## Context

Image hosts go down, rate-limit, change their terms or block regions. An upload that silently fails loses the user's screenshot and breaks the hotkey flow.

## Decision

- Users enable providers and put them in priority order. Tidepool tries each in turn with its own timeout and retry count, and the first success wins.
- If every provider fails, Tidepool shows a notification with a Retry action. The image stays in history so nothing is lost, even when the workflow doesn't save locally.
- Launch providers:
  - Custom HTTP uploader with configurable request and response parsing, able to import ShareX `.sxcu` files
  - S3-compatible storage (AWS S3, Cloudflare R2, Backblaze B2, MinIO)
  - Imgur
  - Update 2026-12-01: Imgur no longer registers new API apps, so Tidepool can't ship a client ID of its own. Instead of an Imgur uploader type, [Setting up uploaders](../uploaders.md) gives an Imgur config for the custom HTTP uploader, for people who registered a client ID before Imgur stopped.
- Planned after launch: Catbox, SFTP.
  - Update 2026-12-20: neither is planned now. Catbox's API takes a multipart form and answers with the link as plain text, which the custom HTTP uploader already handles, and SFTP is dropped.
- Credentials are stored in the system keyring through the Secret Service API, or the Secret portal when sandboxed. The config file never holds secrets.
- Each history entry stores the provider's deletion link or key, so uploads can be removed later.

## Consequences

- Providers share one interface: upload an image and get back a URL plus optional deletion info, with an optional delete operation.
- Each provider is tested in CI against a mock HTTP server.
- `.sxcu` import supports a documented subset of ShareX's request and response syntax, not all of it.
