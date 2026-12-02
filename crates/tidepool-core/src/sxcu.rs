//! Importing ShareX custom uploaders (`.sxcu` files) as `http` uploaders (ADR-0006).
//!
//! ShareX writes them as JSON with the same settings Tidepool's custom HTTP uploader reads, so
//! importing one mostly copies settings across and turns down what Tidepool doesn't support. An
//! `.sxcu` file usually holds its API key in plain text, but Tidepool's config file never holds
//! secrets: values that look like credentials are taken out, to be stored in the keyring, and the
//! config refers to them as `{secret:NAME}`.

use std::collections::{BTreeMap, HashSet};

use serde_json::{Map, Value};

use crate::{
    secrets,
    upload::{
        BodyKind, HttpConfig, HttpMethod, HttpUploader,
        template::{Template, TemplateError, Use},
    },
};

/// An uploader read from an `.sxcu` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Imported {
    pub name: String,
    pub config: HttpConfig,
    /// Values taken out of the config, which refers to each as `{secret:NAME}`. They must be
    /// stored in the keyring for the uploader to work.
    pub secrets: Vec<ExtractedSecret>,
    /// Settings that were left out, each with why.
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSecret {
    pub name: String,
    pub value: String,
    /// Where it came from, such as “the `Authorization` header”.
    pub source: String,
}

#[derive(Debug, thiserror::Error)]
pub enum SxcuError {
    #[error("it isn't valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("it isn't a ShareX custom uploader: {0}")]
    NotAnUploader(String),
    #[error("{0}")]
    Unsupported(String),
    #[error("its {field} setting can't be used: {source}")]
    Template {
        field: String,
        #[source]
        source: TemplateError,
    },
}

/// The settings ShareX writes that Tidepool reads. Any others are reported as ignored.
const KNOWN: [&str; 13] = [
    "Version",
    "Name",
    "DestinationType",
    "RequestMethod",
    "RequestURL",
    "Parameters",
    "Headers",
    "Body",
    "Arguments",
    "FileFormName",
    "URL",
    "DeletionURL",
    "ErrorMessage",
];

/// Reads the `.sxcu` file `text`. The uploader is called `name` if given, or else the name in the
/// file, or else `file_stem`.
pub fn import(text: &str, name: Option<&str>, file_stem: &str) -> Result<Imported, SxcuError> {
    // Files saved on Windows often start with a byte order mark, which JSON doesn't allow.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let Value::Object(file) = serde_json::from_str(text)? else {
        return Err(SxcuError::NotAnUploader(
            "it isn't a JSON object".to_owned(),
        ));
    };
    reject_old_syntax(&file)?;
    let mut ignored = Vec::new();

    if let Some(destinations) = string(&file, "DestinationType")? {
        let takes_images = destinations
            .split(',')
            .any(|kind| matches!(kind.trim(), "ImageUploader" | "FileUploader"));
        if !takes_images {
            return Err(SxcuError::NotAnUploader(format!(
                "it's for `{destinations}`, not images or files"
            )));
        }
    }
    let request_url = string(&file, "RequestURL")?
        .filter(|url| !url.trim().is_empty())
        .ok_or_else(|| SxcuError::NotAnUploader("it has no RequestURL".to_owned()))?;
    let method = match string(&file, "RequestMethod")?
        .unwrap_or_else(|| "POST".to_owned())
        .to_ascii_uppercase()
        .as_str()
    {
        "POST" => HttpMethod::Post,
        "PUT" => HttpMethod::Put,
        "PATCH" => HttpMethod::Patch,
        other => {
            return Err(SxcuError::Unsupported(format!(
                "it sends {other} requests, but Tidepool uploads with POST, PUT or PATCH"
            )));
        }
    };
    let body = match string(&file, "Body")?.as_deref() {
        None | Some("MultipartFormData") => BodyKind::Multipart,
        Some("Binary") => BodyKind::Binary,
        Some("None") => {
            return Err(SxcuError::Unsupported(
                "it doesn't send the file (its Body is None)".to_owned(),
            ));
        }
        Some(other) => {
            return Err(SxcuError::Unsupported(format!(
                "its body type is {other}, but Tidepool only sends multipart forms \
                 (MultipartFormData) or the file as the whole body (Binary)"
            )));
        }
    };

    let name = name
        .map(str::to_owned)
        .or(string(&file, "Name")?)
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| file_stem.to_owned());
    let mut extractor = Extractor::new(&name);
    let parameters = extractor.map(&file, "Parameters", "parameter")?;
    let headers = extractor.map(&file, "Headers", "header")?;
    let mut arguments = extractor.map(&file, "Arguments", "form field")?;
    if body == BodyKind::Binary && !arguments.is_empty() {
        ignored.push("Arguments: they're only sent with a multipart body".to_owned());
        arguments.clear();
    }

    let config = HttpConfig {
        request_url,
        method,
        parameters,
        headers,
        body,
        arguments,
        file_form_name: string(&file, "FileFormName")?
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "file".to_owned()),
        url: string(&file, "URL")?
            .filter(|url| !url.is_empty())
            .unwrap_or_else(|| "{response}".to_owned()),
        deletion_url: string(&file, "DeletionURL")?.filter(|url| !url.is_empty()),
        error_message: string(&file, "ErrorMessage")?.filter(|message| !message.is_empty()),
    };
    check_templates(&config)?;
    HttpUploader::new(&config).map_err(|err| SxcuError::Unsupported(err.to_string()))?;

    for (key, _) in file
        .iter()
        .filter(|(key, _)| !KNOWN.contains(&key.as_str()))
    {
        ignored.push(match key.as_str() {
            "ThumbnailURL" => "ThumbnailURL: Tidepool doesn't use thumbnails".to_owned(),
            "Data" => "Data: it's only used with JSON and XML bodies".to_owned(),
            other => format!("{other}: Tidepool doesn't know this setting"),
        });
    }
    Ok(Imported {
        name,
        config,
        secrets: extractor.secrets,
        ignored,
    })
}

/// Turns down files written for ShareX before version 13, whose placeholders look like
/// `$json:data.link$`.
fn reject_old_syntax(file: &Map<String, Value>) -> Result<(), SxcuError> {
    const OLD: [&str; 6] = [
        "$json:",
        "$regex:",
        "$xml:",
        "$header:",
        "$response$",
        "$filename$",
    ];
    let uses_old = file.contains_key("RegexList")
        || file.contains_key("ResponseType")
        || file.values().any(|value| match value {
            Value::String(text) => OLD.iter().any(|old| text.contains(old)),
            _ => false,
        });
    match uses_old {
        true => Err(SxcuError::Unsupported(
            "it uses the placeholder syntax of ShareX before version 13, such as $json:...$, \
             which Tidepool doesn't read; rewrite those settings with {...} placeholders"
                .to_owned(),
        )),
        false => Ok(()),
    }
}

fn string(file: &Map<String, Value>, key: &str) -> Result<Option<String>, SxcuError> {
    match file.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(SxcuError::NotAnUploader(format!("its {key} isn't text"))),
    }
}

/// Parses each template the way the config file will, so problems are reported against the
/// `.sxcu` setting they came from.
fn check_templates(config: &HttpConfig) -> Result<(), SxcuError> {
    let check = |field: String, text: &str, usage: Use| {
        Template::parse(text, usage)
            .map(drop)
            .map_err(|source| SxcuError::Template { field, source })
    };
    check("RequestURL".to_owned(), &config.request_url, Use::Request)?;
    for (field, map) in [
        ("Parameters", &config.parameters),
        ("Headers", &config.headers),
        ("Arguments", &config.arguments),
    ] {
        for (key, value) in map {
            check(format!("{field} `{key}`"), value, Use::Request)?;
        }
    }
    check("URL".to_owned(), &config.url, Use::Response)?;
    for (field, value) in [
        ("DeletionURL", &config.deletion_url),
        ("ErrorMessage", &config.error_message),
    ] {
        if let Some(value) = value {
            check(field.to_owned(), value, Use::Response)?;
        }
    }
    Ok(())
}

/// Takes credentials out of an uploader's headers, parameters and form fields.
struct Extractor {
    /// The start of each secret's name, from the uploader's name.
    prefix: String,
    secrets: Vec<ExtractedSecret>,
    names: HashSet<String>,
}

impl Extractor {
    fn new(uploader: &str) -> Self {
        let prefix = slug(uploader);
        Self {
            prefix: if prefix.is_empty() {
                "sxcu".to_owned()
            } else {
                prefix
            },
            secrets: Vec::new(),
            names: HashSet::new(),
        }
    }

    /// Reads the settings under `key`, replacing each credential with a `{secret:NAME}`.
    fn map(
        &mut self,
        file: &Map<String, Value>,
        key: &str,
        kind: &str,
    ) -> Result<BTreeMap<String, String>, SxcuError> {
        let entries = match file.get(key) {
            None | Some(Value::Null) => return Ok(BTreeMap::new()),
            Some(Value::Object(entries)) => entries,
            Some(_) => {
                return Err(SxcuError::NotAnUploader(format!(
                    "its {key} isn't a set of names and values"
                )));
            }
        };
        entries
            .iter()
            .map(|(name, value)| {
                let Value::String(value) = value else {
                    return Err(SxcuError::NotAnUploader(format!(
                        "the value of `{name}` in its {key} isn't text"
                    )));
                };
                let value = match is_credential(name, value) {
                    true => self.extract(name, value, kind),
                    false => value.clone(),
                };
                Ok((name.clone(), value))
            })
            .collect()
    }

    fn extract(&mut self, name: &str, value: &str, kind: &str) -> String {
        let base = format!("{}-{}", self.prefix, slug(name));
        let mut secret = base.clone();
        let mut n = 2;
        while !self.names.insert(secret.clone()) {
            secret = format!("{base}-{n}");
            n += 1;
        }
        debug_assert!(secrets::is_valid_name(&secret));
        self.secrets.push(ExtractedSecret {
            name: secret.clone(),
            value: value.to_owned(),
            source: format!("the `{name}` {kind}"),
        });
        format!("{{secret:{secret}}}")
    }
}

/// Whether a header, parameter or form field looks like it holds a credential. Values that are
/// templates, such as `Bearer {secret:x}`, are left alone.
fn is_credential(name: &str, value: &str) -> bool {
    const WORDS: [&str; 10] = [
        "auth",
        "key",
        "token",
        "secret",
        "pass",
        "session",
        "cookie",
        "hash",
        "sig",
        "credential",
    ];
    let name = name.to_ascii_lowercase();
    !value.trim().is_empty()
        && !value.contains(['{', '}', '\\'])
        && WORDS.iter().any(|word| name.contains(word))
}

/// `text` in lowercase with each run of other characters turned into `-`, for secret names.
fn slug(text: &str) -> String {
    let mut slug = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.ends_with('-') {
            slug.push('-');
        }
    }
    slug.trim_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL: &str = r#"{
        "Version": "16.1.0",
        "Name": "Example Host",
        "DestinationType": "ImageUploader, FileUploader",
        "RequestMethod": "POST",
        "RequestURL": "https://img.example.com/api/upload",
        "Parameters": { "api_key": "abc123", "album": "shots" },
        "Headers": { "Authorization": "Bearer xyz789", "Accept": "application/json" },
        "Body": "MultipartFormData",
        "Arguments": { "token": "{secret:mine}", "reqtype": "fileupload" },
        "FileFormName": "image",
        "URL": "{json:data.link}",
        "ThumbnailURL": "{json:data.thumb}",
        "DeletionURL": "https://img.example.com/delete/{json:data.deletehash}",
        "ErrorMessage": "{json:error.message}"
    }"#;

    #[test]
    fn copies_settings_and_takes_out_credentials() {
        let imported = import(FULL, None, "file").unwrap();
        assert_eq!(imported.name, "Example Host");
        let config = &imported.config;
        assert_eq!(config.request_url, "https://img.example.com/api/upload");
        assert_eq!(config.method, HttpMethod::Post);
        assert_eq!(config.body, BodyKind::Multipart);
        assert_eq!(config.file_form_name, "image");
        assert_eq!(config.url, "{json:data.link}");
        assert_eq!(
            config.deletion_url.as_deref(),
            Some("https://img.example.com/delete/{json:data.deletehash}")
        );
        assert_eq!(
            config.error_message.as_deref(),
            Some("{json:error.message}")
        );

        assert_eq!(
            config.parameters["api_key"],
            "{secret:example-host-api-key}"
        );
        assert_eq!(config.parameters["album"], "shots");
        assert_eq!(
            config.headers["Authorization"],
            "{secret:example-host-authorization}"
        );
        assert_eq!(config.headers["Accept"], "application/json");
        // Already a placeholder, so it stays as it is.
        assert_eq!(config.arguments["token"], "{secret:mine}");
        assert_eq!(
            imported.secrets,
            [
                ExtractedSecret {
                    name: "example-host-api-key".to_owned(),
                    value: "abc123".to_owned(),
                    source: "the `api_key` parameter".to_owned(),
                },
                ExtractedSecret {
                    name: "example-host-authorization".to_owned(),
                    value: "Bearer xyz789".to_owned(),
                    source: "the `Authorization` header".to_owned(),
                },
            ]
        );
        assert_eq!(
            imported.ignored,
            ["ThumbnailURL: Tidepool doesn't use thumbnails"]
        );
    }

    #[test]
    fn fills_in_defaults_and_names() {
        let minimal = r#"{ "RequestURL": "https://x.example/" }"#;
        let imported = import(minimal, None, "x-example").unwrap();
        assert_eq!(imported.name, "x-example");
        assert_eq!(imported.config.file_form_name, "file");
        assert_eq!(imported.config.url, "{response}");
        assert_eq!(imported.config.method, HttpMethod::Post);
        assert!(imported.secrets.is_empty());

        let renamed = import(FULL, Some("Mine"), "file").unwrap();
        assert_eq!(renamed.name, "Mine");
        assert_eq!(renamed.secrets[0].name, "mine-api-key");
    }

    #[test]
    fn reads_files_with_a_byte_order_mark() {
        let text = "\u{feff}{ \"RequestURL\": \"https://x.example/\", \"Body\": \"Binary\", \
                    \"RequestMethod\": \"put\", \"Arguments\": { \"a\": \"b\" } }";
        let imported = import(text, None, "x").unwrap();
        assert_eq!(imported.config.method, HttpMethod::Put);
        assert_eq!(imported.config.body, BodyKind::Binary);
        assert!(imported.config.arguments.is_empty());
        assert_eq!(
            imported.ignored,
            ["Arguments: they're only sent with a multipart body"]
        );
    }

    #[test]
    fn secret_names_are_unique() {
        let text = r#"{ "RequestURL": "https://x.example/",
            "Headers": { "X-Key": "one" }, "Arguments": { "x_key": "two" } }"#;
        let imported = import(text, Some("Host"), "x").unwrap();
        let names: Vec<_> = imported.secrets.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["host-x-key", "host-x-key-2"]);
    }

    fn error(text: &str) -> String {
        import(text, None, "x").unwrap_err().to_string()
    }

    #[test]
    fn turns_down_what_tidepool_cant_do() {
        assert!(error(r#"{ "RequestURL": "https://x/", "Body": "JSON" }"#).contains("JSON"));
        assert!(error(r#"{ "RequestURL": "https://x/", "Body": "None" }"#).contains("None"));
        assert!(error(r#"{ "RequestURL": "https://x/", "RequestMethod": "GET" }"#).contains("GET"));
        assert!(
            error(r#"{ "RequestURL": "https://x/", "DestinationType": "URLShortener" }"#)
                .contains("URLShortener")
        );
        assert!(error(r#"{ "RequestURL": "https://x/", "URL": "$json:link$" }"#).contains("13"));
        assert!(error(r#"{ "Name": "no url" }"#).contains("RequestURL"));
        assert!(error("[1, 2]").contains("JSON object"));
        assert!(error("{ nope").contains("valid JSON"));
    }

    #[test]
    fn unsupported_placeholders_name_their_setting() {
        let message = error(r#"{ "RequestURL": "https://x/", "URL": "{xml:/a/b}" }"#);
        assert!(
            message.starts_with("its URL setting can't be used"),
            "{message}"
        );
        let message =
            error(r#"{ "RequestURL": "https://x/", "Arguments": { "id": "{random:a|b}" } }"#);
        assert!(message.contains("Arguments `id`"), "{message}");
    }

    #[test]
    fn credentials_are_recognized_by_name() {
        assert!(is_credential("Authorization", "Bearer x"));
        assert!(is_credential("X-API-Key", "x"));
        assert!(is_credential("userhash", "x"));
        assert!(!is_credential("Accept", "image/png"));
        assert!(!is_credential("token", ""));
        assert!(!is_credential("token", "{secret:t}"));
        assert_eq!(slug("Example Host (2)!"), "example-host-2");
    }
}
