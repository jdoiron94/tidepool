# 14. Workflows live in the config file, and hotkeys go through the GlobalShortcuts portal

- Status: Accepted
- Date: 2026-12-17

## Context

[ADR-0003](0003-hotkeys-run-workflows.md) decided that hotkeys run user-defined workflows. Building it left these questions open: how a workflow is written down, what happens to a capture that isn't saved, when Tidepool has to keep running, and how to work with what the portal does in practice.

Trying the portal on GNOME 50 showed that:

- Registering shortcuts shows a dialog the first time. Registering the same ones again doesn't, so it's quiet at login.
- Anything new shows the dialog for the whole list, with the keys of the ones it knows filled in. Cancelling it leaves the app without any shortcuts until it registers again, including the ones accepted before.
- A shortcut the user leaves without keys is kept too, so registering it again doesn't ask. Its keys can then only be chosen in GNOME Settings.
- A shortcut that's left out when registering is forgotten, keys and all, so registering it again asks. Registering none is quiet, and forgets them all.
- Its portal is version 1, without `ConfigureShortcuts`, which would show the desktop's own settings for an app's shortcuts.
- GNOME shows a shortcut's description, not its ID, and keeps the first description it was given.
- Keys an app suggests appear in the dialog, but aren't saved when the user accepts it.
- The dialog stays up if the app that asked goes away.

## Decision

- **A workflow is a `[[workflows]]` entry in the config file** with a `name`, a `mode`, a list of `steps`, and optionally a `delay` in seconds and whether to `confirm` a region. Preferences edits it in place, as it does the rest of the file ([ADR-0011](0011-settings-window-edits-config-file.md)).
- **The steps are a set, not a sequence.** They are `save`, `copy-image`, `upload`, `copy-link` and `notify`, and they always run in that order. ADR-0003 called for an ordered list, but each step needs the ones before it, so no other order would do anything different. `copy-image` and `copy-link` can't be combined, because the clipboard holds one or the other.
- **A config file without workflows has the defaults**: region, window and monitor, each with a `-save` and an `-upload` version. The first change made in Preferences writes them all to the file. `workflows = []` means there are none.
- **Hotkeys, `tidepool run NAME` and `tidepool capture` share one engine.** `tidepool capture` is a workflow described by its flags.
- **A capture that isn't saved keeps its image with the history**, in `$XDG_DATA_HOME/tidepool/captures`, which only the user can read. It can be opened, copied and uploaded from there like any other. Removing it from the history deletes the image, so that asks first.
- **A workflow without the `notify` step still reports problems.** A hotkey has no terminal to print to. Turning notifications off in Preferences silences those too.
- **Only one capture is taken at a time, but uploads don't hold up the next one.**
- **Hotkeys are off until they're turned on in Preferences**, because they change how Tidepool runs: it then starts at login, through the Background portal, and keeps running. Turning them off undoes both.
- **There is one shortcut per workflow, with the workflow's name as its ID and description.** No keys are suggested.
- **The desktop is asked about a workflow when the user does something that calls for it**: turning hotkeys on, adding or renaming the workflow while Tidepool runs, or setting its keys. Tidepool records which workflows the desktop knows, in `$XDG_STATE_HOME/tidepool/shortcuts`, and registers only those when it starts, so logging in doesn't bring up the dialog. Without a record, as the first time, it registers them all.
- **Each workflow's keys can be set from Preferences**: with Set Shortcut in its menu, or the Keyboard Shortcut row on its page, which also shows them. GNOME's dialog is brought up by registering one shortcut it doesn't know alongside the rest, and it lists them all, so the keys can be chosen there. That's a shortcut with no keys to lose: the workflow's own if it has none, or else one GNOME doesn't know, or one that's left out once so GNOME forgets it. Cancelling then keeps every key. Only when every workflow has keys does the workflow's own shortcut have to be forgotten, and Preferences warns about that first. Where the portal has `ConfigureShortcuts`, the desktop's own settings are shown instead.
- **If the user cancels the dialog**, the shortcuts the desktop knows are registered again without the ones asked about. If it knows none and the user was being offered hotkeys, they're turned off in the config file, so that Tidepool doesn't ask again at every login. A refusal within half a second is the desktop's own and not an answer, so it's retried instead.
- **Tidepool tells the portal its app ID on a separate connection used only for shortcuts and starting at login.** The portal keeps permissions by app ID. Doing so on the connection captures use would make GNOME ask again whether Tidepool may take screenshots.
- **Where the portal is missing**, Preferences offers the workflows' commands as lines to paste into Sway's or Hyprland's config. The lines are commented out, since the keys are the user's to choose.
  - Update 2026-12-20: removed, since Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)). Copy Command in a workflow's menu still gives its command.

## Options considered

- **An ID for each workflow, separate from its name.** Renaming a workflow would keep its keys, but GNOME would go on showing the old name.
- **Registering only the workflows the user picks.** GNOME's dialog already lets each one be left without a key.
- **Suggesting default keys.** GNOME shows them but doesn't save them, so the dialog would promise keys that don't work. For the same reason a workflow's old keys aren't suggested when its keys are set again.
- **Opening GNOME Settings at Tidepool's page to set keys.** It never loses keys, but it's another app, two more steps away from the workflow, and only on GNOME. The page is still mentioned in Preferences.
- **Asking at startup about workflows the desktop doesn't know.** That's how Tidepool first worked, without a record. Cancelling a dialog meant it came back at the next login, and cancelling it there turned hotkeys off, since nothing had been accepted in that run.
- **Not recording captures that aren't saved.** A failed upload would lose the screenshot, which [ADR-0006](0006-upload-fallback-chain.md) rules out.

## Consequences

- Renaming a workflow means choosing its keys again.
- A workflow whose dialog was cancelled has no shortcut until its keys are set in Preferences. So does one added to the config file while Tidepool isn't running.
- When every workflow has keys, cancelling the dialog that changing one's keys brings up leaves it without any, since GNOME had to forget them to ask. Otherwise cancelling changes nothing, apart from GNOME forgetting a workflow that had no keys.
- Changing a workflow's keys can make GNOME's dialog show another workflow as new. It only ever had "Disabled" keys.
- GNOME's dialog lists every workflow, so the user has to find the one they meant. It sorts them by name.
- The keys are the desktop's: Preferences shows them and has the desktop ask for them, but can't set them itself.
- Quitting Tidepool from its menu stops the hotkeys until it's opened again or the next login.
- Images of captures that weren't saved take up space until they're removed from the history.
- The portal needs Tidepool's launcher to be installed, even during development.
- Starting at login gives Tidepool an app ID on GNOME that it doesn't have when run from a terminal, so GNOME may ask once more to allow screenshots.

## Not built yet

The preview step and the cursor option from ADR-0003, and running workflows from a tray menu or over D-Bus.

- Update 2026-12-20: the cursor option is dropped (ADR-0003's update of 2026-12-20).
- Update 2026-12-20: the tray menu is built, shown while hotkeys keep Tidepool running ([ADR-0017](0017-tray-icon.md)).
- Update 2026-12-20: running workflows over D-Bus is dropped ([ADR-0002](0002-resident-service-cli-dbus.md)'s update of 2026-12-20).
- Update 2026-12-20: the preview step is dropped ([ADR-0003](0003-hotkeys-run-workflows.md)'s update of 2026-12-20).

## Still to verify

- KDE Plasma and Hyprland, which also have the GlobalShortcuts portal. Everything above was tried on GNOME 50 only, so the `ConfigureShortcuts` path hasn't run.
  - Update 2026-12-20: Tidepool supports GNOME only ([ADR-0016](0016-gnome-only.md)), so these won't be checked.
- Starting at login in a real session. The file that does it was checked, and Tidepool was started with the command in it.
