# Verbs

The verb registry in `src/verbs.rs` is the single source for command-line completion candidates, hint popup usage/summary text, key bindings, and `:` command parsing.

## Colon-enabled verbs

| Name | Aliases | Usage | Summary | Keys (Normal / Visual) |
| --- | --- | --- | --- | --- |
| `seek-forward` | | `seek-forward [count]` | Seek forward by count gaps | `l` / `l` |
| `seek-back` | | `seek-back [count]` | Seek backward by count gaps | `h` / `h` |
| `frame-next` | | `frame-next [count]` | Move forward count frames | `w` / `w` |
| `frame-prev` | | `frame-prev [count]` | Move backward count frames | `b` / `b` |
| `frame-end` | | `frame-end [count]` | Move to the end of the frame count frames ahead | `e` / `e` |
| `gap-up` | | `gap-up [count]` | Move gap up the base ladder by count steps | `k` / `k` |
| `gap-down` | | `gap-down [count]` | Move gap down the base ladder by count steps | `j` / `j` |
| `undo` | | `undo [count]` | Undo the last cut count times | `u` / |
| `redo` | | `redo [count]` | Redo count cuts | `Ctrl+R` / |
| `search-next` | `next` | `search-next [count]` | Move forward count search hits | `n` / |
| `search-prev` | `prev` | `search-prev [count]` | Move backward count search hits | `N` / |
| `write` | `w` | `write` | Save the current timeline | |
| `quit` | `q` | `quit` | Quit without saving | |
| `write-quit` | `wq` | `write-quit` | Save and quit | |
| `set` | | `set [option [value]]` | Query or set a runtime option | |
| `speed` | | `speed [factor]` | Query or set playback speed (0.1..=16) | |

## Interactive verbs

These verbs have Normal/Visual key bindings but are not accepted as `:` commands:

| Name | Keys (Normal / Visual) | Summary |
| --- | --- | --- |
| `play-toggle` | `Space` / | Play or pause |
| `crop-box` | `c` / | Enter cell-aligned export crop box mode |
| `info-toggle` | `i` / | Toggle the frame statistics HUD |
| `speed-up` | `]` / | Increase playback speed one ladder step |
| `speed-down` | `[` / | Decrease playback speed one ladder step |
| `visual-toggle` | `v` / `v`, `Esc` | Enter or leave visual mode |
| `delete-selection` | / `d` | Delete the selected time range leaving a blank gap |
| `cut-selection` | / `D` | Cut and compress the selected time range |
| `yank-selection` | / `y` | Yank the selected time range into the session register |
| `paste-insert` | `p` / | Insert the yanked segment at the current time |
| `paste-overwrite` | `P` / | Overwrite the timeline from the current time with the yanked segment |
| `search-prompt` | `/` / | Open the search prompt |
| `command-prompt` | `:` / | Open the command prompt |
| `quick-export` | `E` / `E` | Export the current frame or Visual selection next to the cast |
| `goto-start` | `gg` / `gg` | Go to the beginning |
| `goto-end` | `G` / `G` | Go to the end of the timeline |
| `goto-percent` | `%` / `%` | Jump to `count%` of the timeline |

## Completion metadata

Each completion candidate carries:

- `value`: the text written into the command line (canonical name or alias).
- `canonical`: the canonical verb name (for aliases, this is the command they map to).
- `kind`: `verb`, `option`, or `value`.
- `usage`: parameter placeholder, such as `seek-forward [count]` or `set [option [value]]`.
- `summary`: short description shown in candidate rows and the hint popup detail line.

`set` completion uses the option registry: the second token lists option names, boolean options list canonical `on`/`off` values, and duration options show a duration syntax/current-value hint.

`speed` is a colon-enabled verb: completion lists it under the `se`/`speed` prefix and the hint popup shows `speed [factor]  Query or set playback speed (0.1..=16)`; after `speed ` there are no fixed argument candidates, but the usage/summary hint remains. `info-toggle`, `speed-up`, and `speed-down` are interactive-only and report `E: unknown command` as colon commands.
