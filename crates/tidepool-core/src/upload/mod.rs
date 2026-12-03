//! Uploading captures to image hosts through a prioritized fallback chain (ADR-0006): each
//! enabled uploader is tried in order, with its own timeout and retries, until one succeeds.

mod http;
mod s3;
pub mod template;

use std::{sync::Arc, time::Duration};

use reqwest::{Client, Response, StatusCode};

pub use self::http::{BodyKind, HttpConfig, HttpMethod, HttpUploader};
pub use self::s3::{S3Config, S3Uploader};
use self::template::RenderError;
use crate::secrets::Secrets;

/// An encoded image to upload.
#[derive(Debug, Clone)]
pub struct Image {
    pub bytes: Arc<Vec<u8>>,
    pub file_name: String,
    pub mime: &'static str,
}

/// A finished upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uploaded {
    pub url: String,
    /// How to delete the upload, if it can be.
    pub deletion: Option<Deletion>,
}

/// How an upload can be deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Deletion {
    /// A page the host gave that deletes the upload, opened in a browser.
    Link(String),
    /// An object in an S3 bucket, which the uploader that put it there deletes. `address` is the
    /// object's own URL, so a delete can check the uploader still points at the same bucket.
    Object { key: String, address: String },
}

#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("{0}")]
    Config(String),
    #[error("{0}")]
    Template(#[from] RenderError),
    #[error("{}", describe(.0))]
    Request(reqwest::Error),
    #[error("the server answered {status}: {detail}")]
    Status { status: StatusCode, detail: String },
    #[error("the response didn't contain a link: {0}")]
    NoLink(String),
}

impl UploadError {
    /// Wraps a request error without its URL, which may hold a secret.
    fn request(err: reqwest::Error) -> Self {
        Self::Request(err.without_url())
    }

    /// Whether trying again might succeed: the connection failed or timed out, or the server is
    /// busy or broken for now.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Request(err) => err.is_timeout() || err.is_connect() || err.is_request(),
            Self::Status { status, .. } => {
                status.is_server_error()
                    || *status == StatusCode::TOO_MANY_REQUESTS
                    || *status == StatusCode::REQUEST_TIMEOUT
            }
            Self::Config(_) | Self::Template(_) | Self::NoLink(_) => false,
        }
    }
}

/// The most of a response Tidepool reads. Upload responses are short; this stops a misbehaving
/// server from filling memory.
const MAX_RESPONSE: usize = 1 << 20;

/// Reads a response's body, up to [`MAX_RESPONSE`] of it.
async fn read_body(response: &mut Response) -> Result<String, UploadError> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(UploadError::request)? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_RESPONSE {
            body.truncate(MAX_RESPONSE);
            break;
        }
    }
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// The start of a response, on one line, for error messages. Control characters are dropped: a
/// response could otherwise put terminal escape sequences or NUL bytes into a message.
fn excerpt(text: &str) -> String {
    const LIMIT: usize = 200;
    let printable: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let line: String = printable.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(LIMIT) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None if line.is_empty() => "(empty response)".to_owned(),
        None => line,
    }
}

/// A request error with its root cause, such as “error sending request: Connection refused”.
/// reqwest's own message leaves the cause out.
fn describe(err: &reqwest::Error) -> String {
    let mut root = None;
    let mut source = std::error::Error::source(err);
    while let Some(cause) = source {
        root = Some(cause);
        source = cause.source();
    }
    match root {
        Some(cause) => format!("{err}: {cause}"),
        None => err.to_string(),
    }
}

/// An upload method.
#[derive(Debug, Clone)]
pub enum Uploader {
    Http(HttpUploader),
    S3(S3Uploader),
}

impl Uploader {
    /// A short description for lists, such as “HTTP · img.example.com”.
    pub fn summary(&self) -> String {
        match self {
            Self::Http(uploader) => format!("HTTP · {}", uploader.host()),
            Self::S3(uploader) => format!("S3 · {}", uploader.bucket_name()),
        }
    }

    /// The secrets the uploader refers to.
    pub fn secret_names(&self) -> Vec<&str> {
        match self {
            Self::Http(uploader) => uploader.secret_names().collect(),
            Self::S3(uploader) => uploader.secret_names().collect(),
        }
    }

    async fn upload(
        &self,
        client: &Client,
        image: &Image,
        secrets: &Secrets,
        timeout: Duration,
    ) -> Result<Uploaded, UploadError> {
        match self {
            Self::Http(uploader) => uploader.upload(client, image, secrets, timeout).await,
            Self::S3(uploader) => uploader.upload(client, image, secrets, timeout).await,
        }
    }

    /// Deletes an upload this uploader made. Only an S3 object can be deleted this way; a host's
    /// deletion link is opened in a browser instead.
    pub async fn delete(
        &self,
        client: &Client,
        deletion: &Deletion,
        secrets: &Secrets,
        timeout: Duration,
    ) -> Result<(), UploadError> {
        match (self, deletion) {
            (Self::S3(uploader), Deletion::Object { key, address }) => {
                uploader
                    .delete(client, key, address, secrets, timeout)
                    .await
            }
            (_, Deletion::Link(_)) => Err(UploadError::Config(
                "this upload is deleted by opening its deletion link".to_owned(),
            )),
            (Self::Http(_), Deletion::Object { .. }) => Err(UploadError::Config(
                "the uploader that made this upload isn't an S3 uploader any more".to_owned(),
            )),
        }
    }
}

/// An uploader with its place in the chain.
#[derive(Debug, Clone)]
pub struct ChainEntry {
    pub name: String,
    pub timeout: Duration,
    /// How many times to try again after a failure that might not happen twice.
    pub retries: u32,
    pub uploader: Uploader,
}

/// The uploaders to try, in order.
#[derive(Debug, Clone)]
pub struct Chain {
    entries: Vec<ChainEntry>,
    retry_delay: Duration,
}

/// The upload that worked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Success {
    pub uploader: String,
    pub uploaded: Uploaded,
}

/// Every uploader failed. Holds each one's last error, in the order they were tried.
#[derive(Debug, thiserror::Error)]
#[error("{}", self.summary())]
pub struct ChainFailed {
    pub failures: Vec<(String, UploadError)>,
}

impl ChainFailed {
    fn summary(&self) -> String {
        match self.failures.as_slice() {
            [] => "no uploaders are set up".to_owned(),
            [(name, err)] => format!("{name}: {err}"),
            failures => {
                let each: Vec<String> = failures
                    .iter()
                    .map(|(name, err)| format!("{name}: {err}"))
                    .collect();
                format!("every uploader failed ({})", each.join("; "))
            }
        }
    }
}

impl Chain {
    /// How long to wait before the first retry. Each later retry waits one step longer.
    const RETRY_DELAY: Duration = Duration::from_secs(1);

    pub fn new(entries: Vec<ChainEntry>) -> Self {
        Self {
            entries,
            retry_delay: Self::RETRY_DELAY,
        }
    }

    /// Changes the wait before retrying, for tests.
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The secrets any uploader in the chain refers to.
    pub fn secret_names(&self) -> Vec<&str> {
        let mut names: Vec<&str> = self
            .entries
            .iter()
            .flat_map(|entry| entry.uploader.secret_names())
            .collect();
        names.sort_unstable();
        names.dedup();
        names
    }

    /// Uploads `image` with the first uploader that succeeds.
    pub async fn upload(
        &self,
        client: &Client,
        image: &Image,
        secrets: &Secrets,
    ) -> Result<Success, ChainFailed> {
        let mut failures = Vec::new();
        for entry in &self.entries {
            match self.try_entry(entry, client, image, secrets).await {
                Ok(uploaded) => {
                    tracing::info!(
                        uploader = entry.name,
                        url = uploaded.url,
                        "uploaded the capture"
                    );
                    return Ok(Success {
                        uploader: entry.name.clone(),
                        uploaded,
                    });
                }
                Err(err) => {
                    tracing::warn!(uploader = entry.name, %err, "upload failed");
                    failures.push((entry.name.clone(), err));
                }
            }
        }
        Err(ChainFailed { failures })
    }

    async fn try_entry(
        &self,
        entry: &ChainEntry,
        client: &Client,
        image: &Image,
        secrets: &Secrets,
    ) -> Result<Uploaded, UploadError> {
        let mut attempt = 0;
        loop {
            let result = entry
                .uploader
                .upload(client, image, secrets, entry.timeout)
                .await;
            match result {
                Err(err) if err.is_retryable() && attempt < entry.retries => {
                    attempt += 1;
                    tracing::debug!(uploader = entry.name, attempt, %err, "retrying the upload");
                    tokio::time::sleep(self.retry_delay * attempt).await;
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_are_one_short_line() {
        assert_eq!(excerpt("  a\n\n b  "), "a b");
        assert_eq!(excerpt(""), "(empty response)");
        let long = "x".repeat(300);
        assert_eq!(excerpt(&long).chars().count(), 201);
    }

    #[test]
    fn excerpts_drop_control_characters() {
        assert_eq!(
            excerpt("bad\0bytes \x1b[31mred\x1b[0m"),
            "bad bytes [31mred [0m"
        );
    }
}
