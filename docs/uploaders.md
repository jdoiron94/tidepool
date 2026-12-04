# Setting up uploaders

Uploaders are set up in `~/.config/tidepool/config.toml` (or `$XDG_CONFIG_HOME/tidepool/config.toml`). The Uploaders page in Preferences adds and edits them with a form for each type, turns them on and off, changes their order, removes them and imports ShareX uploaders. Its forms show the settings described here, and editing the file by hand works just as well: Preferences keeps your comments and only changes the settings you change. `tidepool capture <mode> --upload` tries each enabled uploader in the order they're listed, and the first that succeeds wins ([ADR-0006](adr/0006-upload-fallback-chain.md)). Its link is copied to the clipboard and printed. If every uploader fails, the image is copied instead, each failure is reported, and the notification's Retry button uploads the saved capture again. The capture is always saved to `~/Pictures/Tidepool`, or the folder chosen in Preferences, as well, so nothing is lost.

The file never holds secrets such as API keys. Store them in the system keyring with `tidepool secret set NAME`, or in the uploader's form in Preferences, and refer to them as `{secret:NAME}`. The form shows a field for each secret a setting refers to as soon as you type it. For S3 storage, it stores the secret access key for you. Removing an uploader in Preferences, or saving one that no longer uses a secret, also removes the secrets no other uploader refers to.

## Example

```toml
version = 1

# Tried first. Answers with JSON like {"data": {"link": "...", "deletehash": "..."}}.
[[uploaders]]
name = "My image host"
type = "http"
request_url = "https://images.example.com/api/upload"
headers = { Authorization = "Bearer {secret:my-host}" }
file_form_name = "image"
url = "{json:data.link}"
deletion_url = "https://images.example.com/delete/{json:data.deletehash}"
error_message = "{json:error.message}"

# Tried if the first fails. Answers with the link as plain text.
[[uploaders]]
name = "Fallback"
type = "http"
request_url = "https://files.example.org/"
timeout = 30
```

Store the first uploader's token with:

```sh
tidepool secret set my-host
```

It's typed without being shown. It can also be piped in, as in `pass show my-host | tidepool secret set my-host`. `tidepool secret remove my-host` deletes it.

## Settings for every uploader

| Key | Meaning | Default |
| --- | --- | --- |
| `name` | Shown in messages. Must be unique. | required |
| `type` | The kind of uploader: [`http`](#the-http-uploader) for almost any image host, or [`s3`](#the-s3-uploader) for S3-compatible storage. | required |
| `enabled` | Set to `false` to skip the uploader without deleting it. | `true` |
| `timeout` | Seconds to wait for each attempt. | `60` |
| `retries` | How many more times to try after a failure that might be temporary: a connection problem, a timeout, a `429` or `408` answer, or a server error (`5xx`). Other failures move straight on to the next uploader. | `1` |

## The `http` uploader

The custom HTTP uploader works with almost any host. Its settings use the same names as a ShareX custom uploader (`.sxcu` file), so an existing ShareX uploader can be [imported](#importing-sharex-uploaders).

| Key | Meaning | Default |
| --- | --- | --- |
| `request_url` | Where to send the image. | required |
| `method` | `POST`, `PUT` or `PATCH`. | `POST` |
| `parameters` | Query parameters added to the URL. | none |
| `headers` | Request headers. | none |
| `body` | `multipart`: a `multipart/form-data` form with the image as a file field. `binary`: the image is the whole request body, sent as `image/png` unless `headers` sets `Content-Type`. | `multipart` |
| `arguments` | Extra fields in a multipart form. | none |
| `file_form_name` | The form field the image goes in. | `file` |
| `url` | Where the link is in the response. | `{response}` |
| `deletion_url` | Where a link that deletes the upload is in the response. It's ignored unless it's an `http` or `https` link. The history window opens it in your browser. | none |
| `error_message` | What to show from a failed response. | the start of the response |

The upload counts as successful when the server answers with a `2xx` status and `url` gives an `http` or `https` link.

### Example: Imgur

Imgur no longer registers new API apps, so this only works with a client ID you registered before it stopped.

```toml
[[uploaders]]
name = "Imgur"
type = "http"
request_url = "https://api.imgur.com/3/image"
headers = { Authorization = "Client-ID {secret:imgur}" }
file_form_name = "image"
url = "{json:data.link}"
error_message = "{json:data.error}"
```

Store the client ID with `tidepool secret set imgur`.

## The `s3` uploader

The `s3` uploader puts the capture in a bucket on Amazon S3 or any storage with the same API, such as Cloudflare R2, Backblaze B2, MinIO or Garage. Each request is signed with AWS Signature Version 4, so the secret key itself is never sent.

| Key | Meaning | Default |
| --- | --- | --- |
| `endpoint` | The service's address, such as `https://s3.eu-west-1.amazonaws.com`. | required |
| `region` | The bucket's region. Cloudflare R2 uses `auto`. | `us-east-1` |
| `bucket` | The bucket's name. | required |
| `access_key_id` | The access key ID, written out or as `{secret:NAME}`. | required |
| `secret_access_key` | The secret access key. It must come from the keyring, written as `{secret:NAME}`. | required |
| `key` | The object's name in the bucket. It can include folders and placeholders, as in `screenshots/{filename}`. | `{filename}` |
| `public_url` | The address the bucket's objects are served from, such as a custom domain. The link is this address followed by the key. | the object's address in the bucket |
| `path_style` | `true` puts the bucket in the path (`https://host/bucket/key`) instead of the host name (`https://bucket.host/key`). MinIO and Garage usually need this. The bucket goes in the path anyway when it can't go in the host name: when the endpoint is an IP address, when the bucket's name has anything but lowercase letters, numbers, hyphens and dots, or when it has dots and the endpoint uses HTTPS, since the service's certificate wouldn't cover the name. | `false` |
| `acl` | A canned ACL for the upload, such as `public-read`. Leave it out for buckets with ACLs turned off, as new AWS buckets have by default: they reject uploads that set one. | none |

The link only works if the uploaded object can be read publicly, for example through a bucket policy, a public domain such as Cloudflare R2's, or `acl`.

Uploads can be deleted from the history window, which signs the request with the uploader's credentials, so they need permission to delete objects (`s3:DeleteObject` on AWS). Tidepool only deletes an upload with the uploader that made it, while it still points at the same bucket: after a change to `endpoint` or `bucket`, or renaming the uploader, earlier uploads have to be deleted another way.

For Cloudflare R2, served from a custom domain:

```toml
[[uploaders]]
name = "R2"
type = "s3"
endpoint = "https://ACCOUNT_ID.r2.cloudflarestorage.com"
region = "auto"
bucket = "screenshots"
access_key_id = "{secret:r2-key-id}"
secret_access_key = "{secret:r2-secret}"
public_url = "https://img.example.com"
```

For MinIO on your own network:

```toml
[[uploaders]]
name = "Home server"
type = "s3"
endpoint = "http://nas.local:9000"
bucket = "screenshots"
path_style = true
access_key_id = "tidepool"
secret_access_key = "{secret:minio}"
```

## Placeholders

Values can include placeholders in braces. The request settings (`request_url`, `parameters`, `headers` and `arguments` for `http`, and `access_key_id`, `secret_access_key` and `key` for `s3`) can use:

| Placeholder | Becomes |
| --- | --- |
| `{filename}` | The saved capture's file name, such as `Tidepool_2026-11-29_21-30-00.png`, or whatever the [file name template](../README.md#file-names-and-formats) makes. |
| `{secret:NAME}` | The secret stored as `NAME`. If it's missing, that uploader fails and the next one is tried. Tidepool's own addition; ShareX doesn't have it. |

The `http` uploader's response settings (`url`, `deletion_url` and `error_message`) can use:

| Placeholder | Becomes |
| --- | --- |
| `{response}` | The whole response. Leading and trailing whitespace is ignored for `url`. |
| `{json:PATH}` | A value from a JSON response, such as `{json:data.link}` or `{json:files[0].url}`. A leading `$.` is allowed, and keys containing dots can be quoted: `{json:['a.b']}`. |
| `{regex:PATTERN}` | The first match of a regular expression in the response. |
| `{regex:PATTERN\|GROUP}` | One capture group of the first match, by number or name: `{regex:href="([^"]+)"\|1}`. |
| `{header:NAME}` | A response header, such as `{header:Location}`. |
| `{responseurl}` | The URL the response came from, after any redirects. |
| `{filename}` | The capture's file name. |

A backslash escapes `{`, `}`, `|` and `\`. Any other backslash is kept, so regular expressions are written as usual: `{regex:\d+}`. In TOML, write such values in single quotes (`'{regex:\d+}'`) so TOML itself doesn't treat the backslashes as escapes.

Mistakes such as an unknown key, an unknown placeholder or an invalid regular expression are reported when the config is read, before anything is uploaded.

## Compared with ShareX

Tidepool supports the subset of ShareX's custom uploader syntax above. These aren't supported: request methods other than `POST`, `PUT` and `PATCH`, other body types (`FormURLEncoded`, `JSON`, `XML`), `{xml:...}`, `{random:...}`, `{select:...}`, `{prompt:...}`, `{base64:...}`, `{inputbox}`, `{outputbox}`, nested placeholders, and the older `$json:...$` syntax.

## Importing ShareX uploaders

```sh
tidepool uploader import my-host.sxcu
```

This adds a ShareX custom uploader (`.sxcu` file) to the config as an `http` uploader. It goes after the uploaders already there, so it's tried last; move it up in Preferences, or move its `[[uploaders]]` table up, to try it sooner. Add `--name NAME` to call it something other than the name in the file, for example when an uploader with that name already exists. The Import button in Preferences does the same, and adds a number to the name if it's taken.

`.sxcu` files usually hold their API key in plain text. Rather than copy it into the config file, the import stores each value that looks like a credential in the keyring and writes `{secret:NAME}` in its place, naming it after the uploader and the setting, such as `my-host-authorization`. A value counts as a credential when the name of its header, parameter or form field contains `auth`, `key`, `token`, `secret`, `pass`, `session`, `cookie`, `hash`, `sig` or `credential`. Check what was imported, and move any other secret into the keyring yourself with `tidepool secret set`.

If the uploader uses something Tidepool doesn't support, such as a `JSON` body or the `$json:...$` syntax of ShareX before version 13, the import stops without changing anything and says why. Settings Tidepool has no use for, such as `ThumbnailURL`, are left out, and the import lists them.
