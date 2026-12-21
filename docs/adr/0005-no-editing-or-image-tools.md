# 5. No image editing or extra image tools

- Status: Accepted
- Date: 2026-11-29

## Context

Many screenshot tools bundle an editor (annotations, redaction, cropping) and extra tools (OCR, QR decoding, color picking, beautify effects). Each of these adds a lot of scope, and dedicated apps already cover them well: Satty and Swappy for annotation, Gradia for beautifying, Frog for OCR.

## Decision

Tidepool focuses on capturing, saving, uploading and keeping a history.

Out of scope:

- Annotation and editing, including redaction, cropping (other than region selection) and undo/redo
- OCR
- QR and barcode decoding
- Color picker
- Beautify effects: padding, backgrounds, shadows, rounded corners
- Auto-redaction suggestions
- Screen recording and GIFs
- Scrolling capture

## Consequences

- The preview window only displays the capture and sends it on: Save, Upload, Copy, Discard.
  - Update 2026-12-20: there's no preview window in v1 ([ADR-0003](0003-hotkeys-run-workflows.md)'s update of 2026-12-20). The History window shows captures without editing tools.
- The codebase stays focused on the Wayland capture and upload problems, which are the project's distinctive parts.
- Users who want to edit captures need another app.
