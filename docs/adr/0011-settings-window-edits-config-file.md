# 11. The settings window edits the config file in place

- Status: Accepted
- Date: 2026-12-01

## Context

Uploaders are set up in `~/.config/tidepool/config.toml` ([ADR-0006](0006-upload-fallback-chain.md)), which people write by hand, often with comments, and may keep with their dotfiles. Tidepool now needs a Preferences window for the save folder, notifications, region confirmation and the uploader list, and somewhere to keep those settings.

The file is the only place uploaders are kept, so the window has to change the file. A file serialized from Tidepool's own types would drop every comment and reorder what's left. Settings kept anywhere else, such as GSettings, would split them between two places: the uploaders in the file and everything else out of sight of anyone editing it.

## Decision

- **Every setting lives in `config.toml`.** The window's settings go in a `[general]` table (`save_folder`, `notifications`, `confirm_region`). Each one is optional and defaults to how Tidepool behaved before it existed, so the format stays at `version = 1`.
- **The window edits the file in place with `toml_edit`.** Comments, formatting and settings it doesn't touch are kept. A moved uploader takes its comments and nested tables with it. A new `[general]` table goes before the uploaders.
- **Each change reads the file again, applies one edit, and checks that the result still reads as a valid config before writing it.** The write replaces the file in one step, following a symlink so dotfile setups keep working. Uploaders are found by name, not position, so an edit made by hand meanwhile can't redirect a change to the wrong uploader.
- **The window watches the file** and reloads when it changes on disk. If the file can't be read, it says why, offers to open the file, and changes nothing until the file is fixed.
- **Captures read `[general]` each time**, so a change applies to the next capture without a restart. A file that can't be read gives the defaults and a warning, so capturing still works. The CLI flags still win: `--notify` and `--no-notify`, `--confirm` and `--no-confirm`.
- **Secrets stay in the keyring.** The window stores them there, and removing an uploader also removes the secrets no other uploader refers to.

## Options considered

- **GSettings for the general settings.** It's the GNOME convention and gives change notifications for free, but it would split the configuration, needs an installed schema (awkward when running from a build tree), and can't hold the uploader list anyway.
- **Rewrite the file from parsed types.** Simpler, but it loses comments and the layout people chose. That's unacceptable for a file meant to be edited by hand.
- **A separate file owned by the window.** It avoids touching hand-written text, but it means two sources of truth for uploaders, and nobody can tell which one wins.

## Consequences

- `tidepool-core` depends on `toml_edit` alongside `toml`. Reading still goes through serde, and editing never decides what's valid: the edited text is parsed the same way before it's written.
- Uploaders written as an inline array (`uploaders = [...]`) instead of `[[uploaders]]` tables can't be reordered or removed from the window. It reports that rather than rewriting them.
- The window and a text editor can both change the file. Each window change starts from the file on disk, so the worst case is an editor buffer that's out of date, which editors already warn about.
- Forms that add and edit uploaders use the same editor. They have to keep any setting they don't show.

## Update 2026-12-01

The uploader forms change only the settings whose values changed. A setting written out at its default stays written, and a comment after a value stays when the value changes. Saving a form also removes secrets the uploader stopped using that no other uploader refers to, as removing an uploader does. The ShareX import adds uploaders through the same editor, so there's one way uploaders are written.
