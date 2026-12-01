# Setting up uploaders

Uploaders are set up in `~/.config/tidepool/config.toml` (or `$XDG_CONFIG_HOME/tidepool/config.toml`). Until there's a settings window, this file is the only way to set them up. `tidepool capture <mode> --upload` tries each enabled uploader in the order they're listed, and the first that succeeds wins ([ADR-0006](adr/0006-upload-fallback-chain.md)). Its link is copied to the clipboard and printed. If every uploader fails, the image is copied instead, each failure is reported, and the notification's Retry button uploads the saved capture again. The capture is always saved to `~/Pictures/Tidepool` as well, so nothing is lost.

The file never holds secrets such as API keys. Store them in the system keyring with `tidepool secret set NAME` and refer to them as `{secret:NAME}`.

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
| `type` | The kind of uploader. Only `http` exists so far; Imgur and S3-compatible storage are planned. | required |
| `enabled` | Set to `false` to skip the uploader without deleting it. | `true` |
| `timeout` | Seconds to wait for each attempt. | `60` |
| `retries` | How many more times to try after a failure that might be temporary: a connection problem, a timeout, a `429` or `408` answer, or a server error (`5xx`). Other failures move straight on to the next uploader. | `1` |

## The `http` uploader

The custom HTTP uploader works with almost any host. Its settings use the same names as a ShareX custom uploader (`.sxcu` file), so an existing ShareX uploader can be copied over by hand. Importing `.sxcu` files directly is planned.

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
| `deletion_url` | Where a link that deletes the upload is in the response. It's ignored unless it's an `http` or `https` link. | none |
| `error_message` | What to show from a failed response. | the start of the response |

The upload counts as successful when the server answers with a `2xx` status and `url` gives an `http` or `https` link.

## Placeholders

Values can include placeholders in braces. The request settings (`request_url`, `parameters`, `headers` and `arguments`) can use:

| Placeholder | Becomes |
| --- | --- |
| `{filename}` | The capture's file name, such as `Tidepool_2026-11-29_21-30-00.png`. |
| `{secret:NAME}` | The secret stored as `NAME`. If it's missing, that uploader fails and the next one is tried. Tidepool's own addition; ShareX doesn't have it. |

The response settings (`url`, `deletion_url` and `error_message`) can use:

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

Tidepool supports the subset of ShareX's custom uploader syntax above. These aren't supported: other body types (`FormURLEncoded`, `JSON`, `XML`), `{xml:...}`, `{random:...}`, `{select:...}`, `{prompt:...}`, `{base64:...}`, `{inputbox}`, `{outputbox}`, nested placeholders, and the older `$json:...$` syntax.
