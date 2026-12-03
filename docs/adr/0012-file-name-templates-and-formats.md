# 12. Captures are named from a template and saved as PNG, JPEG or WebP

- Status: Accepted
- Date: 2026-12-02

## Context

Every capture was saved as a PNG named `Tidepool_<date>_<time>.png`. People want their own names, for example to sort captures by month or to give uploads names that can't be guessed, since an S3 key or a host's file name is often part of the public link. PNG is lossless but large for photos and video frames, and some hosts limit upload sizes, so JPEG and WebP are wanted too.

The clipboard offers only `image/png` ([ADR-0010](0010-own-wayland-clipboard-source.md)), and the saved PNG was the same bytes that were copied.

## Decision

- **A `file_name` template in `[general]` names each capture.** Placeholders go in braces, as in the uploader templates: `{date}`, `{time}`, their parts (`{year}` to `{second}`), `{mode}`, `{width}`, `{height}` and `{random}`. A backslash escapes a brace. The default, `Tidepool_{date}_{time}`, gives the names captures always had. The extension comes from the format and isn't part of the template.
- **A template that can't name a file is an error in the config**, the same as any other invalid setting: an unknown placeholder, a `/`, a control character, a leading `.` (which would hide the file) or nothing at all. Preferences won't write one and says what's wrong as it's typed.
- **`{random}` is ten lowercase letters and digits from the kernel's random source**, about 52 bits, so a link made from the name can't be guessed.
- **`format` is `png`, `jpeg` or `webp`, and `quality` (1 to 100, default 90) applies to the last two.** JPEG puts transparent pixels over white. WebP is lossy, encoded by libwebp through the `webp` crate as [ADR-0007](0007-rust-gtk4-libadwaita.md) planned, and an image too large for WebP (more than 16,383 pixels on a side) is saved as PNG instead, with a warning in the log. Nothing but the pixels is written: no metadata.
- **The clipboard still gets a PNG.** A capture saved as JPEG or WebP is encoded twice: once in its format, for the file and any upload, and once as PNG for the clipboard. Both happen at the same time. This changes one point of ADR-0010: the copied PNG and the saved file are the same bytes only when the format is PNG.
- **Uploads send the saved file**, with its name and the MIME type of its format. Retrying an upload or copying the image again from a notification reads the saved file and tells its format from its first bytes.

## Options considered

- **strftime patterns such as `%Y-%m-%d`.** Familiar from other screenshot tools, but a second template syntax next to the uploaders' braces, and `%` codes are hard to read.
- **An `{app}` placeholder for the captured app's name.** The Wayland portals don't say which app a window belongs to, so it would always be empty on most desktops.
- **A `{counter}` that counts captures.** It needs state kept between runs, and names already get ` (2)`, ` (3)` and so on when they're taken.
- **Copy the saved format to the clipboard.** Fewer apps paste JPEG or WebP than PNG, and a lossy copy would lose detail that pasting into an editor should keep.
- **Lossless WebP only, with the `image` crate.** No C library, but much larger files than lossy WebP, which is the reason to pick WebP.

## Consequences

- Building Tidepool compiles libwebp from source, which needs a C compiler.
- A template that renders an existing name still saves alongside it as ` (2)` and so on, as before.
- A lossy capture copied again from a notification is decoded from the saved file, so it has the saved file's loss. The copy made at capture time comes from the original pixels.
