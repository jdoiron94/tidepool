//! Templates with ShareX-style placeholders, such as `{json:data.link}`, used by the custom HTTP
//! uploader to build requests and read links out of responses.
//!
//! Tidepool supports a subset of ShareX's syntax, documented in `docs/uploaders.md`, plus
//! `{secret:name}` for values kept in the keyring. A backslash escapes `{`, `}`, `|` and `\`; any
//! other backslash is kept, so regular expressions can be written as usual.

use std::{cell::OnceCell, fmt};

use regex::Regex;
use reqwest::header::HeaderMap;
use serde_json::Value;

use crate::secrets::Secrets;

/// A parsed template.
#[derive(Debug, Clone)]
pub struct Template {
    source: String,
    parts: Vec<Part>,
}

#[derive(Debug, Clone)]
enum Part {
    Text(String),
    FileName,
    Secret(String),
    Response,
    ResponseUrl,
    Header(String),
    Json(JsonPath),
    Regex { regex: Regex, group: Group },
}

#[derive(Debug, Clone)]
enum Group {
    Index(usize),
    Name(String),
}

/// Where a template is used, which decides the placeholders it may contain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    /// Part of the request: its URL, a header or a form field.
    Request,
    /// Read from the server's response, such as the link to the upload.
    Response,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{template}`: {problem}")]
pub struct TemplateError {
    template: String,
    problem: String,
}

impl TemplateError {
    pub(crate) fn invalid(template: &str, problem: &str) -> Self {
        Self {
            template: template.to_owned(),
            problem: problem.to_owned(),
        }
    }
}

/// Why a template couldn't be filled in.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RenderError {
    #[error("the secret `{0}` isn't in the keyring; add it with `tidepool secret set {0}`")]
    MissingSecret(String),
    #[error("the response isn't JSON")]
    NotJson,
    #[error("the response has nothing at `{0}`")]
    MissingJson(String),
    #[error("the response doesn't match `{0}`")]
    NoMatch(String),
    #[error("the response has no `{0}` header")]
    MissingHeader(String),
}

/// What a request template can refer to.
pub struct RequestContext<'a> {
    pub file_name: &'a str,
    pub secrets: &'a Secrets,
}

/// What a response template can refer to.
pub struct ResponseContext<'a> {
    pub file_name: &'a str,
    pub body: &'a str,
    /// The URL the response came from, after any redirects.
    pub url: &'a str,
    pub headers: &'a HeaderMap,
    json: OnceCell<Option<Value>>,
}

impl<'a> ResponseContext<'a> {
    pub fn new(file_name: &'a str, body: &'a str, url: &'a str, headers: &'a HeaderMap) -> Self {
        Self {
            file_name,
            body,
            url,
            headers,
            json: OnceCell::new(),
        }
    }

    fn json(&self) -> Option<&Value> {
        self.json
            .get_or_init(|| serde_json::from_str(self.body).ok())
            .as_ref()
    }
}

impl Template {
    pub fn parse(source: &str, usage: Use) -> Result<Self, TemplateError> {
        let error = |problem: String| TemplateError {
            template: source.to_owned(),
            problem,
        };
        let mut parts = Vec::new();
        let mut text = String::new();
        let mut chars = source.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '\\' if chars.peek().is_some_and(|next| is_special(*next)) => {
                    text.push(chars.next().unwrap_or(c));
                }
                '{' => {
                    let body = placeholder_body(&mut chars)
                        .ok_or_else(|| error("a `{` is never closed".to_owned()))?;
                    if !text.is_empty() {
                        parts.push(Part::Text(std::mem::take(&mut text)));
                    }
                    parts.push(Part::parse(&body, usage).map_err(error)?);
                }
                '}' => return Err(error("a `}` has no matching `{`; write `\\}`".to_owned())),
                _ => text.push(c),
            }
        }
        if !text.is_empty() {
            parts.push(Part::Text(text));
        }
        Ok(Self {
            source: source.to_owned(),
            parts,
        })
    }

    /// The template as written.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The names of the secrets the template refers to.
    pub fn secret_names(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().filter_map(|part| match part {
            Part::Secret(name) => Some(name.as_str()),
            _ => None,
        })
    }

    pub fn render_request(&self, context: &RequestContext) -> Result<String, RenderError> {
        self.render(|part, out| {
            match part {
                Part::FileName => out.push_str(context.file_name),
                Part::Secret(name) => {
                    let value = context
                        .secrets
                        .get(name)
                        .ok_or_else(|| RenderError::MissingSecret(name.clone()))?;
                    out.push_str(value);
                }
                _ => unreachable!("rejected when parsing a request template"),
            }
            Ok(())
        })
    }

    pub fn render_response(&self, context: &ResponseContext) -> Result<String, RenderError> {
        self.render(|part, out| {
            match part {
                Part::FileName => out.push_str(context.file_name),
                Part::Response => out.push_str(context.body),
                Part::ResponseUrl => out.push_str(context.url),
                Part::Header(name) => {
                    let value = context
                        .headers
                        .get(name.as_str())
                        .and_then(|value| value.to_str().ok())
                        .ok_or_else(|| RenderError::MissingHeader(name.clone()))?;
                    out.push_str(value);
                }
                Part::Json(path) => {
                    let json = context.json().ok_or(RenderError::NotJson)?;
                    match path.find(json) {
                        Some(Value::String(text)) => out.push_str(text),
                        Some(Value::Null) | None => {
                            return Err(RenderError::MissingJson(path.to_string()));
                        }
                        Some(other) => out.push_str(&other.to_string()),
                    }
                }
                Part::Regex { regex, group } => {
                    let captures = regex
                        .captures(context.body)
                        .ok_or_else(|| RenderError::NoMatch(regex.to_string()))?;
                    let matched = match group {
                        Group::Index(index) => captures.get(*index),
                        Group::Name(name) => captures.name(name),
                    };
                    let matched = matched.ok_or_else(|| RenderError::NoMatch(regex.to_string()))?;
                    out.push_str(matched.as_str());
                }
                Part::Secret(_) | Part::Text(_) => unreachable!("handled by render"),
            }
            Ok(())
        })
    }

    fn render(
        &self,
        mut placeholder: impl FnMut(&Part, &mut String) -> Result<(), RenderError>,
    ) -> Result<String, RenderError> {
        let mut out = String::new();
        for part in &self.parts {
            match part {
                Part::Text(text) => out.push_str(text),
                other => placeholder(other, &mut out)?,
            }
        }
        Ok(out)
    }
}

impl fmt::Display for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.source)
    }
}

fn is_special(c: char) -> bool {
    matches!(c, '{' | '}' | '|' | '\\')
}

/// Reads a placeholder up to its closing `}`, keeping escapes so the argument can still be split
/// on unescaped `|`. Returns `None` if it's never closed.
fn placeholder_body(chars: &mut std::iter::Peekable<std::str::Chars>) -> Option<String> {
    let mut body = String::new();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek().is_some_and(|next| is_special(*next)) => {
                body.push(c);
                body.push(chars.next()?);
            }
            '}' => return Some(body),
            _ => body.push(c),
        }
    }
    None
}

/// Splits `text` on unescaped `|` and removes the escapes.
fn split_arguments(text: &str) -> Vec<String> {
    let mut arguments = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        let current = arguments.len() - 1;
        match c {
            '\\' if chars.peek().is_some_and(|next| is_special(*next)) => {
                if let Some(next) = chars.next() {
                    arguments[current].push(next);
                }
            }
            '|' => arguments.push(String::new()),
            _ => arguments[current].push(c),
        }
    }
    arguments
}

/// Removes the escapes from `text`, keeping every `|`.
fn unescape(text: &str) -> String {
    split_arguments(text).join("|")
}

impl Part {
    fn parse(body: &str, usage: Use) -> Result<Self, String> {
        let (name, argument) = match body.split_once(':') {
            Some((name, argument)) => (name, Some(argument)),
            None => (body, None),
        };
        let name = name.trim().to_ascii_lowercase();
        let required = |what: &str| {
            argument
                .filter(|argument| !argument.is_empty())
                .ok_or_else(|| format!("`{{{name}}}` needs {what}, as in `{{{name}:{what}}}`"))
        };
        let part = match name.as_str() {
            "filename" => Self::FileName,
            "secret" => {
                let secret = &unescape(required("name")?);
                if !crate::secrets::is_valid_name(secret) {
                    return Err(format!(
                        "`{secret}` isn't a valid secret name: use letters, digits, `-`, `_` and `.`"
                    ));
                }
                Self::Secret(secret.to_owned())
            }
            "response" => Self::Response,
            "responseurl" => Self::ResponseUrl,
            "header" => Self::Header(unescape(required("name")?)),
            "json" => Self::Json(JsonPath::parse(&unescape(required("path")?))?),
            "regex" => {
                let arguments = split_arguments(required("pattern")?);
                let regex = Regex::new(&arguments[0]).map_err(|err| err.to_string())?;
                let group = match arguments.get(1).map(|group| group.trim()) {
                    None | Some("") => Group::Index(0),
                    Some(group) => match group.parse() {
                        Ok(index) if index < regex.captures_len() => Group::Index(index),
                        Ok(index) => return Err(format!("the pattern has no group {index}")),
                        Err(_) if regex.capture_names().flatten().any(|n| n == group) => {
                            Group::Name(group.to_owned())
                        }
                        Err(_) => return Err(format!("the pattern has no group named `{group}`")),
                    },
                };
                Self::Regex { regex, group }
            }
            other => return Err(format!("`{{{other}}}` isn't a placeholder Tidepool knows")),
        };
        let allowed = match usage {
            Use::Request => matches!(part, Self::FileName | Self::Secret(_)),
            Use::Response => !matches!(part, Self::Secret(_)),
        };
        if !allowed {
            let place = match usage {
                Use::Request => "in a request; it only works when reading the response",
                Use::Response => "when reading the response; it only works in a request",
            };
            return Err(format!("`{{{name}}}` can't be used {place}"));
        }
        Ok(part)
    }
}

/// A path into a JSON document, such as `data.link` or `files[0].url`. A leading `$` or `$.` is
/// allowed, as in JSONPath.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsonPath(Vec<Step>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Key(String),
    Index(usize),
}

impl JsonPath {
    fn parse(path: &str) -> Result<Self, String> {
        let invalid = || format!("`{path}` isn't a JSON path like `data.link` or `files[0].url`");
        let rest = path.trim();
        let rest = rest.strip_prefix('$').unwrap_or(rest);
        let mut rest = rest.strip_prefix('.').unwrap_or(rest);
        let mut steps = Vec::new();
        while !rest.is_empty() {
            if let Some(bracketed) = rest.strip_prefix('[') {
                // `[0]`, `['key']` or `["key"]`. A quoted key may contain dots and brackets.
                let (step, after) = match bracketed.chars().next() {
                    Some(quote @ ('\'' | '"')) => {
                        let close = bracketed[1..].find(quote).ok_or_else(invalid)? + 1;
                        let after = bracketed[close + 1..]
                            .strip_prefix(']')
                            .ok_or_else(invalid)?;
                        (Step::Key(bracketed[1..close].to_owned()), after)
                    }
                    _ => {
                        let close = bracketed.find(']').ok_or_else(invalid)?;
                        let index = bracketed[..close].trim().parse().map_err(|_| invalid())?;
                        (Step::Index(index), &bracketed[close + 1..])
                    }
                };
                steps.push(step);
                rest = after;
            } else {
                let end = rest.find(['.', '[']).unwrap_or(rest.len());
                if end == 0 {
                    return Err(invalid());
                }
                steps.push(Step::Key(rest[..end].to_owned()));
                rest = &rest[end..];
            }
            // Steps are joined by `.`, or follow straight on with `[`.
            if let Some(after) = rest.strip_prefix('.') {
                if after.is_empty() || after.starts_with(['.', '[']) {
                    return Err(invalid());
                }
                rest = after;
            } else if !rest.is_empty() && !rest.starts_with('[') {
                return Err(invalid());
            }
        }
        if steps.is_empty() {
            return Err(invalid());
        }
        Ok(Self(steps))
    }

    fn find<'v>(&self, mut value: &'v Value) -> Option<&'v Value> {
        for step in &self.0 {
            value = match step {
                Step::Key(key) => value.get(key)?,
                Step::Index(index) => value.get(index)?,
            };
        }
        Some(value)
    }
}

impl fmt::Display for JsonPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, step) in self.0.iter().enumerate() {
            match step {
                Step::Key(key) if i == 0 => write!(f, "{key}")?,
                Step::Key(key) => write!(f, ".{key}")?,
                Step::Index(index) => write!(f, "[{index}]")?,
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use reqwest::header::HeaderValue;

    use super::*;

    fn response(template: &str, body: &str) -> Result<String, RenderError> {
        let mut headers = HeaderMap::new();
        headers.insert(
            "location",
            HeaderValue::from_static("https://example.com/l"),
        );
        let context = ResponseContext::new("shot.png", body, "https://example.com/up", &headers);
        Template::parse(template, Use::Response)
            .unwrap()
            .render_response(&context)
    }

    fn request(template: &str, secrets: &Secrets) -> Result<String, RenderError> {
        let context = RequestContext {
            file_name: "shot.png",
            secrets,
        };
        Template::parse(template, Use::Request)
            .unwrap()
            .render_request(&context)
    }

    fn parse_error(template: &str, usage: Use) -> String {
        Template::parse(template, usage).unwrap_err().to_string()
    }

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(
            response("https://example.com", "").unwrap(),
            "https://example.com"
        );
    }

    #[test]
    fn response_placeholders() {
        assert_eq!(
            response("{response}", "https://x.y/a\n").unwrap(),
            "https://x.y/a\n"
        );
        assert_eq!(
            response("{responseurl}", "").unwrap(),
            "https://example.com/up"
        );
        assert_eq!(
            response("{header:Location}", "").unwrap(),
            "https://example.com/l"
        );
        assert_eq!(response("{filename}", "").unwrap(), "shot.png");
        assert_eq!(
            response("{header:x-missing}", ""),
            Err(RenderError::MissingHeader("x-missing".to_owned()))
        );
    }

    #[test]
    fn json_paths() {
        let body = r#"{"data":{"link":"https://i.example/a","id":7,"files":[{"url":"u0"},{"url":"u1"}]},"a.b":"dotted"}"#;
        assert_eq!(
            response("{json:data.link}", body).unwrap(),
            "https://i.example/a"
        );
        assert_eq!(
            response("{json:$.data.link}", body).unwrap(),
            "https://i.example/a"
        );
        assert_eq!(
            response("https://d.example/{json:data.id}", body).unwrap(),
            "https://d.example/7"
        );
        assert_eq!(response("{json:data.files[1].url}", body).unwrap(), "u1");
        assert_eq!(response("{json:['a.b']}", body).unwrap(), "dotted");
        assert_eq!(
            response("{json:data.nope}", body),
            Err(RenderError::MissingJson("data.nope".to_owned()))
        );
        assert_eq!(
            response("{json:data}", "not json"),
            Err(RenderError::NotJson)
        );
    }

    #[test]
    fn invalid_json_paths_are_rejected() {
        for path in [
            "{json:}",
            "{json:a..b}",
            "{json:a[0}",
            "{json:a[x]}",
            "{json:a[0]b}",
        ] {
            assert!(Template::parse(path, Use::Response).is_err(), "{path}");
        }
    }

    #[test]
    fn regex_groups() {
        let body = r#"<a href="https://x.example/abc">"#;
        assert_eq!(
            response(r#"{regex:https://[^"]+}"#, body).unwrap(),
            "https://x.example/abc"
        );
        assert_eq!(
            response(r#"{regex:href="([^"]+)"|1}"#, body).unwrap(),
            "https://x.example/abc"
        );
        assert_eq!(
            response(r#"{regex:x\.example/(?<id>\w+)|id}"#, body).unwrap(),
            "abc"
        );
        // An escaped `|` is part of the pattern.
        assert_eq!(response(r"{regex:abc\|xyz}", body).unwrap(), "abc");
        assert!(matches!(
            response("{regex:nothing}", body),
            Err(RenderError::NoMatch(_))
        ));
    }

    #[test]
    fn invalid_regexes_are_rejected() {
        assert!(parse_error("{regex:(}", Use::Response).contains("regex"));
        assert!(parse_error("{regex:a(b)|2}", Use::Response).contains("no group 2"));
        assert!(parse_error("{regex:a|name}", Use::Response).contains("no group named"));
    }

    #[test]
    fn escapes() {
        assert_eq!(
            response(r"\{literal\} \\ \| \d", "").unwrap(),
            r"{literal} \ | \d"
        );
    }

    #[test]
    fn unbalanced_braces_are_rejected() {
        assert!(parse_error("{json:a", Use::Response).contains("never closed"));
        assert!(parse_error("a}", Use::Response).contains("no matching"));
    }

    #[test]
    fn secrets_fill_requests() {
        let mut secrets = Secrets::default();
        secrets.insert("token", "s3cret");
        assert_eq!(
            request("Bearer {secret:token}", &secrets).unwrap(),
            "Bearer s3cret"
        );
        assert_eq!(request("{filename}", &secrets).unwrap(), "shot.png");
        assert_eq!(
            request("{secret:other}", &secrets),
            Err(RenderError::MissingSecret("other".to_owned()))
        );
    }

    #[test]
    fn placeholders_are_limited_to_where_they_make_sense() {
        assert!(parse_error("{json:a}", Use::Request).contains("only works when reading"));
        assert!(parse_error("{secret:a}", Use::Response).contains("only works in a request"));
        assert!(parse_error("{random}", Use::Request).contains("isn't a placeholder"));
        assert!(parse_error("{secret:a b}", Use::Request).contains("valid secret name"));
        assert!(parse_error("{header}", Use::Response).contains("needs name"));
    }

    #[test]
    fn secret_names_are_listed() {
        let template = Template::parse("{secret:a}-{filename}-{secret:b}", Use::Request).unwrap();
        assert_eq!(template.secret_names().collect::<Vec<_>>(), ["a", "b"]);
    }
}
