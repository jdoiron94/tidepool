//! The S3-compatible uploader: puts the image in a bucket on AWS S3 or a service with the same API,
//! such as Cloudflare R2, Backblaze B2, MinIO or Garage. The request is signed with AWS Signature
//! Version 4 as a presigned URL, so the secret key never leaves this machine. See
//! `docs/uploaders.md`.

use std::time::Duration;

use reqwest::{Client, Url, header::CONTENT_TYPE};
use rusty_s3::{
    Bucket, Credentials, S3Action as _, UrlStyle,
    actions::{DeleteObject, PutObject},
};
use serde::Deserialize;

use super::{
    Deletion, Image, UploadError, Uploaded, excerpt, read_body,
    template::{RequestContext, Template, TemplateError, Use},
};
use crate::secrets::Secrets;

/// How long a signed request stays valid: longer than an upload takes, and short enough that a
/// URL that leaks, such as into a log, is soon useless.
const SIGNATURE_LIFETIME: Duration = Duration::from_secs(15 * 60);

/// An S3-compatible uploader as written in the config file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct S3Config {
    /// The service's address, such as `https://s3.us-east-1.amazonaws.com`.
    pub endpoint: String,
    #[serde(default = "default_region")]
    pub region: String,
    pub bucket: String,
    pub access_key_id: String,
    /// Must come from the keyring, as a `{secret:NAME}` placeholder.
    pub secret_access_key: String,
    /// The object's name in the bucket.
    #[serde(default = "default_key")]
    pub key: String,
    /// Where the bucket's objects can be seen. The link is this followed by the key. Without it,
    /// the link is the object's own address, which only works for a public bucket.
    pub public_url: Option<String>,
    /// Address the bucket in the path (`https://host/bucket/key`) rather than the host name
    /// (`https://bucket.host/key`). MinIO and Garage usually need this. Without it, the bucket
    /// still goes in the path when it can't go in the host name, as with an IP address.
    #[serde(default)]
    pub path_style: bool,
    /// A canned ACL to give the object, such as `public-read`, for buckets that use ACLs.
    pub acl: Option<String>,
}

/// Every setting at its default, and empty settings where there's no default.
impl Default for S3Config {
    fn default() -> Self {
        Self {
            endpoint: String::new(),
            region: default_region(),
            bucket: String::new(),
            access_key_id: String::new(),
            secret_access_key: String::new(),
            key: default_key(),
            public_url: None,
            path_style: false,
            acl: None,
        }
    }
}

fn default_region() -> String {
    "us-east-1".to_owned()
}

fn default_key() -> String {
    "{filename}".to_owned()
}

/// An S3-compatible uploader, with its templates parsed and its bucket address worked out.
#[derive(Debug, Clone)]
pub struct S3Uploader {
    bucket: Bucket,
    access_key_id: Template,
    secret_access_key: Template,
    key: Template,
    public_url: Option<Url>,
    acl: Option<String>,
}

impl S3Uploader {
    pub fn new(config: &S3Config) -> Result<Self, TemplateError> {
        let request = |text: &str| Template::parse(text, Use::Request);
        let endpoint = web_url(&config.endpoint)?;
        if config.bucket.trim().is_empty() {
            return Err(TemplateError::invalid(
                &config.bucket,
                "the bucket is empty",
            ));
        }
        let style = match config.path_style || !fits_in_host_name(&config.bucket, &endpoint) {
            true => UrlStyle::Path,
            false => UrlStyle::VirtualHost,
        };
        let bucket = Bucket::new(
            endpoint,
            style,
            config.bucket.clone(),
            config.region.clone(),
        )
        .map_err(|err| {
            TemplateError::invalid(
                &config.endpoint,
                &format!("can't address the bucket there: {err}"),
            )
        })?;
        let secret_access_key = request(&config.secret_access_key)?;
        if secret_access_key.secret_names().next().is_none() {
            return Err(TemplateError::invalid(
                &config.secret_access_key,
                "the secret access key must come from the keyring: write it as {secret:NAME} \
                 and store it with `tidepool secret set NAME`",
            ));
        }
        let acl = config.acl.clone().filter(|acl| !acl.trim().is_empty());
        if acl
            .as_deref()
            .is_some_and(|acl| !acl.bytes().all(|b| b.is_ascii_graphic()))
        {
            return Err(TemplateError::invalid(
                config.acl.as_deref().unwrap_or_default(),
                "isn't a canned ACL",
            ));
        }
        Ok(Self {
            bucket,
            access_key_id: request(&config.access_key_id)?,
            secret_access_key,
            key: request(&config.key)?,
            public_url: config.public_url.as_deref().map(web_url).transpose()?,
            acl,
        })
    }

    pub fn bucket_name(&self) -> &str {
        self.bucket.name()
    }

    /// The secrets the request refers to.
    pub fn secret_names(&self) -> impl Iterator<Item = &str> {
        [&self.access_key_id, &self.secret_access_key, &self.key]
            .into_iter()
            .flat_map(Template::secret_names)
    }

    pub async fn upload(
        &self,
        client: &Client,
        image: &Image,
        secrets: &Secrets,
        timeout: Duration,
    ) -> Result<Uploaded, UploadError> {
        let context = RequestContext {
            file_name: &image.file_name,
            secrets,
        };
        let key = self.key.render_request(&context)?;
        // A leading slash would make an empty first segment, which services treat differently.
        let key = key.trim_start_matches('/');
        if key.is_empty() {
            return Err(UploadError::Config("the key is empty".to_owned()));
        }
        let credentials = self.credentials(&context)?;

        // Headers that are signed must be sent exactly as signed.
        let mut action = PutObject::new(&self.bucket, Some(&credentials), key);
        action.headers_mut().insert("content-type", image.mime);
        if let Some(acl) = &self.acl {
            action.headers_mut().insert("x-amz-acl", acl.as_str());
        }
        let mut request = client
            .put(action.sign(SIGNATURE_LIFETIME))
            .timeout(timeout)
            .header(CONTENT_TYPE, image.mime)
            .body(image.bytes.to_vec());
        if let Some(acl) = &self.acl {
            request = request.header("x-amz-acl", acl);
        }

        let mut response = request.send().await.map_err(UploadError::request)?;
        let status = response.status();
        if !status.is_success() {
            let body = read_body(&mut response).await?;
            return Err(UploadError::Status {
                status,
                detail: error_detail(&body),
            });
        }
        Ok(Uploaded {
            url: self.link(key),
            deletion: Some(Deletion::Object {
                key: key.to_owned(),
                address: self.bucket.object_url(key).into(),
            }),
        })
    }

    /// Deletes the object at `key`, which this uploader put at `address`. Refuses if the uploader
    /// now puts objects somewhere else, where `key` could be a different object.
    pub async fn delete(
        &self,
        client: &Client,
        key: &str,
        address: &str,
        secrets: &Secrets,
        timeout: Duration,
    ) -> Result<(), UploadError> {
        if self.bucket.object_url(key).as_str() != address {
            return Err(UploadError::Config(
                "the uploader has moved to another bucket or service since this upload, so it \
                 can't delete it"
                    .to_owned(),
            ));
        }
        let file_name = key.rsplit('/').next().unwrap_or(key);
        let credentials = self.credentials(&RequestContext { file_name, secrets })?;
        let action = DeleteObject::new(&self.bucket, Some(&credentials), key);
        let mut response = client
            .delete(action.sign(SIGNATURE_LIFETIME))
            .timeout(timeout)
            .send()
            .await
            .map_err(UploadError::request)?;
        let status = response.status();
        // Deleting an object that's already gone succeeds.
        if !status.is_success() {
            let body = read_body(&mut response).await?;
            return Err(UploadError::Status {
                status,
                detail: error_detail(&body),
            });
        }
        Ok(())
    }

    fn credentials(&self, context: &RequestContext) -> Result<Credentials, UploadError> {
        Ok(Credentials::new(
            self.access_key_id.render_request(context)?,
            self.secret_access_key.render_request(context)?,
        ))
    }

    fn link(&self, key: &str) -> String {
        match &self.public_url {
            Some(base) => {
                let mut url = base.clone();
                url.path_segments_mut()
                    .expect("http and https URLs have paths")
                    .pop_if_empty()
                    .extend(key.split('/'));
                url.into()
            }
            None => self.bucket.object_url(key).into(),
        }
    }
}

fn web_url(text: &str) -> Result<Url, TemplateError> {
    Url::parse(text.trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https") && url.host().is_some())
        .ok_or_else(|| TemplateError::invalid(text, "isn't an http or https URL"))
}

/// The code and message from an S3 error response, such as
/// `<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>`.
fn error_detail(body: &str) -> String {
    let element = |name: &str| {
        let start = body.find(&format!("<{name}>"))? + name.len() + 2;
        let end = start + body[start..].find(&format!("</{name}>"))?;
        Some(unescape(&body[start..end]))
    };
    match (element("Code"), element("Message")) {
        (Some(code), Some(message)) => excerpt(&format!("{code}: {message}")),
        (Some(code), None) => excerpt(&code),
        _ => excerpt(body),
    }
}

/// Whether `bucket` can go in the host name of `endpoint`, as in `https://bucket.host/key`. It
/// can't when the endpoint is an IP address, or when the bucket's name isn't made of DNS labels:
/// lowercase letters, numbers and hyphens, separated by dots. Over HTTPS it can't have dots
/// either, because a service's certificate covers one label in front of its own name.
fn fits_in_host_name(bucket: &str, endpoint: &Url) -> bool {
    let label = |label: &str| {
        (1..=63).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    };
    // `web_url` checked there's a host, so one that isn't a domain is an IP address.
    endpoint.domain().is_some()
        && bucket.split('.').all(label)
        && !(endpoint.scheme() == "https" && bucket.contains('.'))
}

/// Replaces the escapes XML text uses for markup characters.
fn unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(extra: &str) -> S3Config {
        toml::from_str(&format!(
            r#"
            endpoint = "https://s3.example.com"
            bucket = "shots"
            access_key_id = "AKID"
            secret_access_key = "{{secret:s3}}"
            {extra}
            "#
        ))
        .unwrap()
    }

    fn uploader(extra: &str) -> S3Uploader {
        S3Uploader::new(&config(extra)).unwrap()
    }

    #[test]
    fn links_use_the_object_address_by_default() {
        assert_eq!(
            uploader("").link("a b.png"),
            "https://shots.s3.example.com/a%20b.png"
        );
        assert_eq!(
            uploader("path_style = true").link("dir/a.png"),
            "https://s3.example.com/shots/dir/a.png"
        );
    }

    #[test]
    fn links_can_use_a_public_address() {
        let nested = uploader(r#"public_url = "https://img.example.com/s/""#);
        assert_eq!(
            nested.link("dir/a b#1.png"),
            "https://img.example.com/s/dir/a%20b%231.png"
        );
        let bare = uploader(r#"public_url = "https://img.example.com""#);
        assert_eq!(bare.link("a.png"), "https://img.example.com/a.png");
    }

    #[test]
    fn the_secret_key_must_come_from_the_keyring() {
        let mut config = config("");
        config.secret_access_key = "wJalrXUtnFEMI".to_owned();
        let err = S3Uploader::new(&config).unwrap_err().to_string();
        assert!(err.contains("must come from the keyring"), "{err}");
        assert!(
            err.contains("wJalrXUtnFEMI"),
            "the message names the value: {err}"
        );
    }

    #[test]
    fn endpoints_must_be_web_addresses() {
        let mut config = config("");
        config.endpoint = "s3.example.com".to_owned();
        assert!(S3Uploader::new(&config).is_err());
        config.endpoint = "ftp://s3.example.com".to_owned();
        assert!(S3Uploader::new(&config).is_err());
    }

    /// The link to `a.png` with the endpoint and bucket given.
    fn link_at(endpoint: &str, bucket: &str) -> String {
        let mut config = config("");
        config.endpoint = endpoint.to_owned();
        config.bucket = bucket.to_owned();
        S3Uploader::new(&config).unwrap().link("a.png")
    }

    #[test]
    fn ip_address_endpoints_put_the_bucket_in_the_path() {
        for endpoint in ["http://127.0.0.1:9000", "http://[::1]:9000"] {
            assert_eq!(
                link_at(endpoint, "shots"),
                format!("{endpoint}/shots/a.png")
            );
        }
    }

    #[test]
    fn buckets_that_cant_be_in_a_host_name_go_in_the_path() {
        for (bucket, path) in [
            ("Shots", "Shots"),
            ("my_shots", "my_shots"),
            ("-shots", "-shots"),
            ("shots..1", "shots..1"),
            ("my shots", "my%20shots"),
            ("shots:1", "shots%3A1"),
        ] {
            assert_eq!(
                link_at("https://s3.example.com", bucket),
                format!("https://s3.example.com/{path}/a.png")
            );
        }
        assert_eq!(
            link_at("https://s3.example.com", "my-shots-2"),
            "https://my-shots-2.s3.example.com/a.png"
        );
    }

    #[test]
    fn buckets_with_dots_go_in_the_path_over_https() {
        assert_eq!(
            link_at("https://s3.example.com", "img.example.org"),
            "https://s3.example.com/img.example.org/a.png"
        );
        assert_eq!(
            link_at("http://s3.example.com", "img.example.org"),
            "http://img.example.org.s3.example.com/a.png"
        );
    }

    #[test]
    fn reads_the_secrets_it_needs() {
        let mut config = config("");
        config.access_key_id = "{secret:s3-id}".to_owned();
        let uploader = S3Uploader::new(&config).unwrap();
        let mut names: Vec<_> = uploader.secret_names().collect();
        names.sort_unstable();
        assert_eq!(names, ["s3", "s3-id"]);
    }

    #[test]
    fn error_details_come_from_the_xml() {
        let body = r#"<?xml version="1.0" encoding="UTF-8"?>
            <Error><Code>AccessDenied</Code><Message>Access &amp; more</Message></Error>"#;
        assert_eq!(error_detail(body), "AccessDenied: Access & more");
        assert_eq!(
            error_detail("<Error><Code>NoSuchBucket</Code></Error>"),
            "NoSuchBucket"
        );
        assert_eq!(error_detail("gateway timeout"), "gateway timeout");
        assert_eq!(error_detail(""), "(empty response)");
    }
}
