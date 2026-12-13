# Workspaces

Open **Settings → Automations → Workspaces**. The same profiles appear in Start. The first **+ Profile** saves the current setup. Rename it **Desk**, make a copy, then select and activate the copy to customize it. **Previous** toggles between the two most recent profiles. A manual switch or creating a profile pauses automatic switching.

## Example

Create profiles named **Desk**, **Play**, and **Travel**. Import [the example rules](workspace-rules.example.json), review the list, and choose **Replace**. The list stays paused until you enable **Automatic switching**. **Append** keeps your existing order and fallback and adds the imported rules at the end.

- A foreground game selects Play.
- On battery with one connected screen, Travel takes priority over the time rule.
- On Friday and Saturday nights, Play applies from 22:00 through 05:59 the following day.
- Otherwise Desk applies. Select **Keep current** to stay on the current profile instead.

**+ Rule** combines conditions. Click the profile, window, power and screen buttons to cycle choices. To match a program, enter its executable file name or use the last external app. Click the arrows to change priority. The first matching enabled rule wins. The preview shows the last external app and the proposed result even while paused. Switching waits for a stable target for at least 700 ms on the existing monitor tick. Opening a menu, dragging, editing a rule, or focusing Lucent cancels a pending switch. A manual choice remains in effect across restarts until you turn automation back on.

## Per-screen visibility

Enable different bars per screen, select the display in General, then use **Hide this bar**. Shared mode preserves the previous behavior. You can keep one bar visible during games on another display, or hide a specific bar for a local game, fullscreen app, maximized window, or game or fullscreen app. Maximized also includes windows that cover the monitor. This controls forced hiding. Auto-hide and desktop-only behavior still apply. Game detection for the local policy is independent of global Game Mode.

## Rules file, version 1

The maximum file size is 256 KiB. Use UTF-8 JSON. Unknown fields, versions, missing profiles and invalid conditions are rejected before saving. Profile names must match exactly. Imports cannot launch programs.

| Field | Values |
| --- | --- |
| `version` | Required integer 1 |
| `enabled` | Boolean. Ignored on import, which always starts paused |
| `fallback` | Existing profile name, or null to keep current |
| `rules` | Ordered array of up to 64 rules |
| `rules[].profile` | Existing profile name |
| `disabled` | Boolean, defaults to false |
| `app` | Executable basename, e.g. Code.exe. ASCII case insensitive. No paths or wildcards |
| `window` | any, game, fullscreen, maximized, desktop |
| `power` | any, plugged, battery, saver |
| `screens` | Exact display count, 0 for any |
| `hours` | Local HH:MM-HH:MM. Start inclusive, end exclusive. An overnight interval belongs to the day it started |
| `days` | Unique ISO weekday numbers, Monday 1 through Sunday 7. Empty means every day |

Specify at least one condition per rule. Export contains profile names and conditions only. Profile contents remain in Lucent's local database. Automatic activation restores bar appearance, layouts, widget configuration and pins while keeping current system integration and account preferences. Manually activating a profile retains Lucent's existing full-profile behavior. Renaming a profile updates references. Deleting it removes rules targeting it and clears a matching fallback.

## Windows checks

1. Run `cargo test --locked --release --workspace --exclude glyphon`.
2. With two displays, put a media bar on the secondary display. Set that bar to Never and set the main one to Game or fullscreen. Enter and leave fullscreen on the main screen. The secondary bar should remain usable.
3. Switch profiles while the main bar is hidden. Check that it reappears when its new policy allows it.
4. With switching paused, preview an overnight rule, then import a file with an unknown profile. Confirm the saved rules remain intact.
5. Enable the rules, alternate briefly between two apps, and then keep a matching app in front. Only the stable selection should apply. Switch back manually and restart to check that automation stays paused.
