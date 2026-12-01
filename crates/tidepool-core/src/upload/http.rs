//! The custom HTTP uploader: sends the image to any host, described in the config file with the
//! same fields as a ShareX custom uploader (`.sxcu`). See `docs/uploaders.md`.

use std::{collections::BTreeMap, time::Duration};

use reqwest::{
    Client, Method, Url,
    header::{CONTENT_TYPE, HeaderName, HeaderValue},
    multipart::{Form, Part},
};
use serde::Deserialize;

use super::{
    Image, UploadError, Uploaded,
    template::{RequestContext, ResponseContext, Template, TemplateError, Use},
};
use crate::secrets::Secrets;

/// The most of a response Tidepool reads. Upload responses are short; this stops a misbehaving
/// server from filling memory.
const MAX_RESPONSE: usize = 1 << 20;

/// A custom HTTP uploader as written in the config file.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HttpConfig {
    pub request_url: String,
    #[serde(default)]
    pub method: HttpMethod,
    /// Query parameters added to the request URL.
    #[serde(default)]
    pub parameters: BTreeMap<String, String>,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
    #[serde(default)]
    pub body: BodyKind,
    /// Extra form fields sent with a multipart upload.
    #[serde(default)]
    pub arguments: BTreeMap<String, String>,
    /// The form field the image is sent in, for a multipart upload.
    #[serde(default = "default_file_form_name")]
    pub file_form_name: String,
    /// Where the link to the upload is in the response.
    #[serde(default = "default_url")]
    pub url: String,
    pub deletion_url: Option<String>,
    /// What to show from a failed response. Without it, the start of the response is shown.
    pub error_message: Option<String>,
}

fn default_file_form_name() -> String {
    "file".to_owned()
}

fn default_url() -> String {
    "{response}".to_owned()
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum HttpMethod {
    #[default]
    Post,
    Put,
    Patch,
}

/// How the image is sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyKind {
    /// As a file field in a `multipart/form-data` form, with the arguments as other fields.
    #[default]
    Multipart,
    /// As the whole request body.
    Binary,
}

/// A custom HTTP uploader, with its templates parsed.
#[derive(Debug, Clone)]
pub struct HttpUploader {
    request_url: Template,
    method: Method,
    parameters: Vec<(String, Template)>,
    headers: Vec<(HeaderName, Template)>,
    body: BodyKind,
    arguments: Vec<(String, Template)>,
    file_form_name: String,
    url: Template,
    deletion_url: Option<Template>,
    error_message: Option<Template>,
}

impl HttpUploader {
    pub fn new(config: &HttpConfig) -> Result<Self, TemplateError> {
        let request = |text: &str| Template::parse(text, Use::Request);
        let response = |text: &str| Template::parse(text, Use::Response);
        let pairs = |map: &BTreeMap<String, String>| {
            map.iter()
                .map(|(name, value)| Ok((name.clone(), request(value)?)))
                .collect::<Result<Vec<_>, TemplateError>>()
        };
        let headers = config
            .headers
            .iter()
            .map(|(name, value)| {
                let header = HeaderName::from_bytes(name.as_bytes())
                    .map_err(|_| TemplateError::invalid(name, "isn't a valid header name"))?;
                Ok((header, request(value)?))
            })
            .collect::<Result<_, TemplateError>>()?;
        Ok(Self {
            request_url: request(&config.request_url)?,
            method: match config.method {
                HttpMethod::Post => Method::POST,
                HttpMethod::Put => Method::PUT,
                HttpMethod::Patch => Method::PATCH,
            },
            parameters: pairs(&config.parameters)?,
            headers,
            body: config.body,
            arguments: pairs(&config.arguments)?,
            file_form_name: config.file_form_name.clone(),
            url: response(&config.url)?,
            deletion_url: config.deletion_url.as_deref().map(response).transpose()?,
            error_message: config.error_message.as_deref().map(response).transpose()?,
        })
    }

    /// The secrets the request refers to.
    pub fn secret_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(&self.request_url)
            .chain(self.parameters.iter().map(|(_, t)| t))
            .chain(self.headers.iter().map(|(_, t)| t))
            .chain(self.arguments.iter().map(|(_, t)| t))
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
        let mut url = Url::parse(&self.request_url.render_request(&context)?)
            .map_err(|err| UploadError::Config(format!("the request URL is invalid: {err}")))?;
        if !self.parameters.is_empty() {
            let mut query = url.query_pairs_mut();
            for (name, value) in &self.parameters {
                query.append_pair(name, &value.render_request(&context)?);
            }
        }

        let mut request = client.request(self.method.clone(), url).timeout(timeout);
        let mut has_content_type = false;
        for (name, value) in &self.headers {
            let value = HeaderValue::from_str(&value.render_request(&context)?).map_err(|_| {
                UploadError::Config(format!(
                    "the `{name}` header has characters HTTP can't send"
                ))
            })?;
            has_content_type |= name == CONTENT_TYPE;
            request = request.header(name, value);
        }
        request = match self.body {
            BodyKind::Multipart => {
                let mut form = Form::new();
                for (name, value) in &self.arguments {
                    form = form.text(name.clone(), value.render_request(&context)?);
                }
                let file = Part::bytes(image.bytes.to_vec())
                    .file_name(image.file_name.clone())
                    .mime_str(image.mime)
                    .map_err(UploadError::request)?;
                request.multipart(form.part(self.file_form_name.clone(), file))
            }
            BodyKind::Binary if has_content_type => request.body(image.bytes.to_vec()),
            BodyKind::Binary => request
                .header(CONTENT_TYPE, image.mime)
                .body(image.bytes.to_vec()),
        };

        let mut response = request.send().await.map_err(UploadError::request)?;
        let status = response.status();
        let final_url = response.url().to_string();
        let headers = response.headers().clone();
        let mut body = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(UploadError::request)? {
            body.extend_from_slice(&chunk);
            if body.len() > MAX_RESPONSE {
                body.truncate(MAX_RESPONSE);
                break;
            }
        }
        let body = String::from_utf8_lossy(&body);
        let response = ResponseContext::new(&image.file_name, &body, &final_url, &headers);

        if !status.is_success() {
            let detail = self
                .error_message
                .as_ref()
                .and_then(|template| template.render_response(&response).ok())
                .filter(|message| !message.trim().is_empty())
                .unwrap_or_else(|| excerpt(&body));
            return Err(UploadError::Status { status, detail });
        }

        let link = self.url.render_response(&response)?;
        let link = link.trim();
        let deletion_url = self.deletion_url.as_ref().and_then(|template| {
            template
                .render_response(&response)
                .inspect_err(|err| tracing::debug!(%err, "no deletion link in the response"))
                .ok()
                .and_then(|link| web_link(&link))
        });
        Ok(Uploaded {
            url: web_link(link).ok_or_else(|| UploadError::NoLink(excerpt(link)))?,
            deletion_url,
        })
    }
}

/// `text` as an `http` or `https` link, normalized, or `None` if it isn't one. A parsed URL has
/// no control characters, so it's safe to print and to pass to C APIs.
fn web_link(text: &str) -> Option<String> {
    Url::parse(text.trim())
        .ok()
        .filter(|url| matches!(url.scheme(), "http" | "https"))
        .map(String::from)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_drop_control_characters() {
        assert_eq!(
            excerpt("bad\0bytes \x1b[31mred\x1b[0m"),
            "bad bytes [31mred [0m"
        );
    }

    #[test]
    fn only_web_links_count() {
        assert_eq!(
            web_link(" https://x.example/a \n").as_deref(),
            Some("https://x.example/a")
        );
        assert_eq!(web_link("ftp://x.example/a"), None);
        assert_eq!(web_link("not a link"), None);
    }

    #[test]
    fn excerpts_are_one_short_line() {
        assert_eq!(excerpt("  a\n\n b  "), "a b");
        assert_eq!(excerpt(""), "(empty response)");
        let long = "x".repeat(300);
        assert_eq!(excerpt(&long).chars().count(), 201);
    }
}
