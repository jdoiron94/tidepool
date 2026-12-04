//! The custom HTTP uploader and the fallback chain against a mock HTTP server, configured the way
//! a user would write them in the config file.

use std::{sync::Arc, time::Duration};

use tidepool_core::{
    config::Config,
    secrets::Secrets,
    upload::{Chain, Deletion, Image, UploadError, Uploaded, template::RenderError},
};
use wiremock::{
    Mock, MockServer, Request, ResponseTemplate,
    matchers::{body_bytes, body_string_contains, header, method, path, query_param},
};

const PNG: &[u8] = b"not really a png";

fn image() -> Image {
    Image {
        bytes: Arc::new(PNG.to_vec()),
        file_name: "shot.png".to_owned(),
        mime: "image/png",
    }
}

fn chain(toml: &str) -> Chain {
    Config::parse(&format!("version = 1\n{toml}"))
        .unwrap()
        .chain()
        .with_retry_delay(Duration::ZERO)
}

fn secrets() -> Secrets {
    let mut secrets = Secrets::default();
    secrets.insert("token", "s3cret");
    secrets
}

#[tokio::test]
async fn multipart_upload_reads_links_from_json() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/upload"))
        .and(query_param("key", "s3cret"))
        .and(header("authorization", "Bearer s3cret"))
        .and(body_string_contains(r#"name="image"; filename="shot.png""#))
        .and(body_string_contains(r#"name="reqtype""#))
        .and(body_string_contains("not really a png"))
        .respond_with(
            ResponseTemplate::new(200).set_body_string(
                r#"{"data":{"link":"https://i.example/abc.png","deletehash":"xyz"}}"#,
            ),
        )
        .expect(1)
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "host"
        type = "http"
        request_url = "{}/upload"
        parameters = {{ key = "{{secret:token}}" }}
        headers = {{ Authorization = "Bearer {{secret:token}}" }}
        arguments = {{ reqtype = "fileupload" }}
        file_form_name = "image"
        url = "{{json:data.link}}"
        deletion_url = "https://i.example/delete/{{json:data.deletehash}}"
        "#,
        server.uri()
    ));
    let success = chain
        .upload(&reqwest::Client::new(), &image(), &secrets())
        .await
        .unwrap();
    assert_eq!(success.uploader, "host");
    assert_eq!(
        success.uploaded,
        Uploaded {
            url: "https://i.example/abc.png".to_owned(),
            deletion: Some(Deletion::Link("https://i.example/delete/xyz".to_owned())),
        }
    );
}

#[tokio::test]
async fn binary_upload_reads_a_plain_text_link() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/shot.png"))
        .and(header("content-type", "image/png"))
        .and(body_bytes(PNG))
        .respond_with(ResponseTemplate::new(201).set_body_string("https://x.example/shot.png\n"))
        .expect(1)
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "bin"
        type = "http"
        method = "PUT"
        body = "binary"
        request_url = "{}/{{filename}}"
        "#,
        server.uri()
    ));
    let success = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap();
    assert_eq!(success.uploaded.url, "https://x.example/shot.png");
    assert_eq!(success.uploaded.deletion, None);
}

#[tokio::test]
async fn failures_report_the_error_message_and_are_not_retried() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(413).set_body_string(r#"{"error":"too big"}"#))
        .expect(1)
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "host"
        type = "http"
        retries = 3
        request_url = "{}/"
        error_message = "{{json:error}}"
        "#,
        server.uri()
    ));
    let failed = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap_err();
    let [(name, err)] = failed.failures.as_slice() else {
        panic!("{failed:?}");
    };
    assert_eq!(name, "host");
    assert!(
        matches!(err, UploadError::Status { status, detail } if status.as_u16() == 413 && detail == "too big")
    );
    assert_eq!(
        failed.to_string(),
        "host: the server answered 413 Payload Too Large: too big"
    );
}

#[tokio::test]
async fn responses_without_a_link_fail() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>Upload OK</html>"))
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "host"
        type = "http"
        request_url = "{}/"
        "#,
        server.uri()
    ));
    let failed = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap_err();
    assert!(
        matches!(&failed.failures[0].1, UploadError::NoLink(text) if text == "<html>Upload OK</html>")
    );
}

#[tokio::test]
async fn the_next_uploader_is_tried_after_retries_run_out() {
    let broken = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(503))
        .expect(2)
        .mount(&broken)
        .await;
    let working = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("https://w.example/1"))
        .expect(1)
        .mount(&working)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "broken"
        type = "http"
        retries = 1
        request_url = "{}/"

        [[uploaders]]
        name = "working"
        type = "http"
        request_url = "{}/"
        "#,
        broken.uri(),
        working.uri()
    ));
    let success = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap();
    assert_eq!(success.uploader, "working");
}

#[tokio::test]
async fn slow_uploaders_time_out() {
    let slow = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_string("https://s.example/1")
                .set_delay(Duration::from_secs(5)),
        )
        .mount(&slow)
        .await;
    let working = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("https://w.example/1"))
        .mount(&working)
        .await;

    // Timeouts are whole seconds in the config, so set the slow one directly.
    let mut config = Config::parse(&format!(
        r#"
        version = 1
        [[uploaders]]
        name = "slow"
        type = "http"
        retries = 0
        request_url = "{}/"

        [[uploaders]]
        name = "working"
        type = "http"
        request_url = "{}/"
        "#,
        slow.uri(),
        working.uri()
    ))
    .unwrap();
    config.uploaders[0].timeout = Duration::from_millis(200);

    let started = std::time::Instant::now();
    let success = config
        .chain()
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap();
    assert_eq!(success.uploader, "working");
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[tokio::test]
async fn an_uploader_missing_its_secret_is_skipped_without_a_request() {
    let needs_secret = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&needs_secret)
        .await;
    let working = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("https://w.example/1"))
        .mount(&working)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "private"
        type = "http"
        request_url = "{}/"
        headers = {{ Authorization = "{{secret:missing}}" }}

        [[uploaders]]
        name = "public"
        type = "http"
        request_url = "{}/"
        "#,
        needs_secret.uri(),
        working.uri()
    ));
    assert_eq!(chain.secret_names(), ["missing"]);
    let success = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap();
    assert_eq!(success.uploader, "public");
}

#[tokio::test]
async fn when_everything_fails_each_failure_is_reported() {
    let chain = chain(
        r#"
        [[uploaders]]
        name = "a"
        type = "http"
        request_url = "http://127.0.0.1:9/"
        retries = 0
        headers = { Authorization = "{secret:missing}" }

        [[uploaders]]
        name = "b"
        type = "http"
        request_url = "http://127.0.0.1:9/"
        retries = 0
        "#,
    );
    let failed = chain
        .upload(&reqwest::Client::new(), &image(), &Secrets::default())
        .await
        .unwrap_err();
    assert_eq!(failed.failures.len(), 2);
    assert!(matches!(
        &failed.failures[0].1,
        UploadError::Template(RenderError::MissingSecret(name)) if name == "missing"
    ));
    assert!(matches!(&failed.failures[1].1, UploadError::Request(err) if err.is_connect()));
    let message = failed.to_string();
    assert!(
        message.starts_with("every uploader failed (a: the secret `missing`"),
        "{message}"
    );
    // Request errors don't repeat the URL, which may hold a secret.
    assert!(!message.contains("127.0.0.1"), "{message}");
}

/// The value of a query parameter of `request`.
fn query(request: &Request, name: &str) -> Option<String> {
    request
        .url
        .query_pairs()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.into_owned())
}

#[tokio::test]
async fn s3_upload_puts_a_signed_object() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .and(path("/shots/dir/shot.png"))
        .and(header("content-type", "image/png"))
        .and(header("x-amz-acl", "public-read"))
        .and(body_bytes(PNG))
        .and(query_param("X-Amz-Algorithm", "AWS4-HMAC-SHA256"))
        .and(|request: &Request| {
            // The access key and region are in the credential scope, the headers sent are signed,
            // and the secret itself is nowhere in the request.
            let credential = query(request, "X-Amz-Credential").unwrap_or_default();
            let signed = query(request, "X-Amz-SignedHeaders").unwrap_or_default();
            credential.starts_with("AKID/")
                && credential.ends_with("/auto/s3/aws4_request")
                && signed == "content-type;host;x-amz-acl"
                && query(request, "X-Amz-Signature").is_some_and(|sig| sig.len() == 64)
                && !request.url.as_str().contains("s3cret")
        })
        .respond_with(ResponseTemplate::new(200))
        .expect(1)
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "bucket"
        type = "s3"
        endpoint = "{}"
        region = "auto"
        bucket = "shots"
        path_style = true
        access_key_id = "AKID"
        secret_access_key = "{{secret:token}}"
        key = "dir/{{filename}}"
        public_url = "https://img.example.com"
        acl = "public-read"
        "#,
        server.uri()
    ));
    assert_eq!(chain.secret_names(), ["token"]);
    let success = chain
        .upload(&reqwest::Client::new(), &image(), &secrets())
        .await
        .unwrap();
    assert_eq!(
        success.uploaded,
        Uploaded {
            url: "https://img.example.com/dir/shot.png".to_owned(),
            deletion: Some(Deletion::Object {
                key: "dir/shot.png".to_owned(),
                address: format!("{}/shots/dir/shot.png", server.uri()),
            }),
        }
    );
}

/// A config with one S3 uploader, for the bucket `bucket` on `server`. The server's address is an
/// IP address, so the bucket goes in the path.
fn s3_uploader(server: &MockServer, bucket: &str) -> Config {
    Config::parse(&format!(
        r#"
        version = 1
        [[uploaders]]
        name = "bucket"
        type = "s3"
        endpoint = "{}"
        bucket = "{bucket}"
        access_key_id = "AKID"
        secret_access_key = "{{secret:token}}"
        "#,
        server.uri()
    ))
    .unwrap()
}

#[tokio::test]
async fn s3_uploads_can_be_deleted() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path("/shots/dir/shot.png"))
        .and(query_param("X-Amz-Algorithm", "AWS4-HMAC-SHA256"))
        .and(|request: &Request| !request.url.as_str().contains("s3cret"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;

    let config = s3_uploader(&server, "shots");
    let deletion = Deletion::Object {
        key: "dir/shot.png".to_owned(),
        address: format!("{}/shots/dir/shot.png", server.uri()),
    };
    config.uploaders[0]
        .uploader
        .delete(
            &reqwest::Client::new(),
            &deletion,
            &secrets(),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn s3_deletes_refuse_an_uploader_that_moved_buckets() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(204))
        .expect(0)
        .mount(&server)
        .await;

    // The upload was made to the `shots` bucket; the uploader now uses `other`.
    let config = s3_uploader(&server, "other");
    let deletion = Deletion::Object {
        key: "shot.png".to_owned(),
        address: format!("{}/shots/shot.png", server.uri()),
    };
    let err = config.uploaders[0]
        .uploader
        .delete(
            &reqwest::Client::new(),
            &deletion,
            &secrets(),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("moved to another bucket"), "{err}");
}

#[tokio::test]
async fn s3_delete_errors_report_the_code_and_message() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .respond_with(ResponseTemplate::new(403).set_body_string(
            "<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>",
        ))
        .mount(&server)
        .await;

    let config = s3_uploader(&server, "shots");
    let deletion = Deletion::Object {
        key: "shot.png".to_owned(),
        address: format!("{}/shots/shot.png", server.uri()),
    };
    let err = config.uploaders[0]
        .uploader
        .delete(
            &reqwest::Client::new(),
            &deletion,
            &secrets(),
            Duration::from_secs(5),
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.to_string(),
        "the server answered 403 Forbidden: AccessDenied: Access Denied"
    );
}

#[tokio::test]
async fn s3_errors_report_the_code_and_message() {
    let server = MockServer::start().await;
    Mock::given(method("PUT"))
        .respond_with(ResponseTemplate::new(403).set_body_string(
            r#"<?xml version="1.0" encoding="UTF-8"?>
            <Error><Code>SignatureDoesNotMatch</Code><Message>The request signature we calculated does not match the signature you provided.</Message></Error>"#,
        ))
        .expect(1)
        .mount(&server)
        .await;

    let chain = chain(&format!(
        r#"
        [[uploaders]]
        name = "bucket"
        type = "s3"
        retries = 3
        endpoint = "{}"
        bucket = "shots"
        access_key_id = "AKID"
        secret_access_key = "{{secret:token}}"
        "#,
        server.uri()
    ));
    let failed = chain
        .upload(&reqwest::Client::new(), &image(), &secrets())
        .await
        .unwrap_err();
    assert_eq!(
        failed.to_string(),
        "bucket: the server answered 403 Forbidden: SignatureDoesNotMatch: The request signature \
         we calculated does not match the signature you provided."
    );
}
