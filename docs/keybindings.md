# Keybindings

## Verb keys

Normal and Visual keys share one verb registry:

| Verb | Normal | Visual | Count meaning |
| --- | --- | --- | --- |
| `seek-forward` | `l` | `l` | Move forward `count * gap_ms`, clamped to the timeline |
| `seek-back` | `h` | `h` | Move backward `count * gap_ms`, clamped to the timeline |
| `frame-next` | `w` | `w` | Move to the start of frame `count` frames ahead (clamped to `total_ms`) |
| `frame-prev` | `b` | `b` | Move to the start of frame `count` frames back (clamped to `0`) |
| `frame-end` | `e` | `e` | Move to the end of frame `count` frames ahead (`1e` is the current frame end) |
| `quick-export` | `E` | `E` | Ignore count |
| `crop-box` | `c` | | Ignore count; enter Crop mode |
| `gap-up` | `k` | `k` | Move gap up `count` ladder steps |
| `gap-down` | `j` | `j` | Move gap down `count` ladder steps |
| `play-toggle` | `Space` | | Ignore count |
| `info-toggle` | `i` | | Ignore count; toggles the frame statistics HUD |
| `speed-up` | `]` | | Ignore count; next speed ladder step (`0.25x`/`0.5x`/`1x`/`2x`/`4x`) |
| `speed-down` | `[` | | Ignore count; previous speed ladder step |
| `visual-toggle` | `v` | `v` / `Esc` | Ignore count |
| `delete-selection` | | `d` | Ignore count |
| `cut-selection` | | `D` | Ignore count |
| `yank-selection` | | `y` | Ignore count |
| `paste-insert` | `p` | | Ignore count |
| `paste-overwrite` | `P` | | Ignore count |
| `undo` | `u` | | Repeat up to `count` times |
| `redo` | `Ctrl+R` | | Repeat up to `count` times |
| `search-prompt` | `/` | | Ignore count |
| `search-next` | `n` | | Move `count` hits forward |
| `search-prev` | `N` | | Move `count` hits backward |
| `command-prompt` | `:` | | Ignore count |
| `goto-start` | `gg` | `gg` | Ignore count |
| `goto-end` | `G` | `G` | Ignore count |
| `goto-percent` | `%` | `%` | Jump to `count%` of total duration (clamped to 100%) |

Normal mode has no `d`, `D`, `y`, or `Ctrl+R` binding. Visual mode ignores unlisted keys, including `c`, `Space`, `/`, `n`, `N`, `u`, `Ctrl+R`, `p`, `P`, `i`, `[`, and `]`.

`i` toggles the active tab's frame statistics HUD only in Normal mode; it ignores counts, has no `:` command, and is not bound in Visual or prompt modes. The HUD shows `f <k>/<count>  dt <ms>ms  changed <n>  cells <n>` on its own row between the timeline bar and the bottom bar when the host has at least 4 rows; on shorter terminals it is hidden while the tab keeps its enabled state and cache. See [usage.md](usage.md) for the frame statistics definitions and invalidation rules.

`]` and `[` move through the five-step playback speed ladder `0.25x`, `0.5x`, `1x`, `2x`, `4x`, ignoring counts and doing nothing at the endpoints; a custom `:speed` value steps to the nearest strictly higher/lower ladder step. `:speed [factor]` queries or sets any positive decimal speed in `0.1..=16`.

In Visual mode `:` opens the command prompt while preserving the anchor/cursor selection; `Esc` or empty `Enter` returns to the original Visual state, and executing a nonempty command exits to Normal. Tab keys `Ctrl+t`, `Ctrl+n`, `Ctrl+p`, and `Ctrl+w` are global and work from any mode. `g` is a two-key prefix: `gg` goes to the beginning; pressing `g` followed by any other key cancels the prefix and ignores that key. `50%` jumps to 50% of the total duration, `150%` clamps to the end. In Visual mode these motions move the cursor endpoint and keep the anchor.

In Visual mode, `d` deletes `(start, end]` while preserving the total timeline duration: the deleted range shows a blank default terminal screen, and frames at and after `end` match the original timeline. `D` performs the legacy compressed cut, removing the range and shifting later events earlier. Both exit Visual mode and set `current_ms` to `start`; counts are ignored.

`E` is quick export: in Normal mode it exports the current frame (`current_ms`) as a PNG (never applying playback speed), and in Visual mode it exports the selection `[min(anchor, cursor), max(anchor, cursor)]` as an MP4 using the playback speed at launch as its speed snapshot (changing playback speed during the export does not affect the running task). Output goes next to the active tab's cast file using the cast file stem and bottom-bar duration text without colons, for example `demo-11.123s.png` or `demo-1m5.000s-1m15.000s.mp4`. Counts are ignored (`2E` equals `E`), `quick-export` has no colon command (`:quick-export` reports `E: unknown command`), and `E` in Command or Search prompts is an ordinary character. A scratch tab without a path reports `E: no file path`; an empty Visual selection reports `E: invalid export range: from must be less than to` and keeps Visual mode and the selection; pressing `E` while an export is active or the workspace is read-only reports `E: export already running`. Quick export shares the background worker, progress display, atomic overwrite, read-only rules, and cancellation behavior of `:export-frame` and `:export-video`; see [usage.md](usage.md#interactive-export) for details.

Also in Visual mode, `y` copies the selected segment `(start, end]` into the session unnamed register and exits Visual mode without changing events, gaps, search state, or undo history; an empty selection is a no-op and keeps Visual mode. In Normal mode, `p` inserts the yanked segment at the current time (shifting later events and increasing total duration), while `P` overwrites the target interval starting at the current time (restoring the original target frame at its end, or extending total duration when past the end). Both ignore counts. Pasting with an empty register shows `E: nothing to paste` and changes nothing. The register lives only in the current process and is never written to the cast.

## Crop mode

Normal-mode `c` (`crop-box`, interactive-only with no colon command; the separate `:crop` command queries/sets/clears the active crop without entering Crop mode) enters Crop mode. It ignores and clears counts, pauses playback if playing, preserves `current_ms`, and starts `crop_cursor` at the active crop's top-left cell (or `(0,0)` when no crop is active). If the visible cast canvas is empty (zero visible columns or rows), it reports `E: no visible canvas` and stays in Normal mode without pausing. Crop mode is not available from Visual mode; prompt modes treat `c` as ordinary text.

| Key | Action |
| --- | --- |
| `h` / `Left` | Move the spatial cursor left 1 cell, clamped to the visible cast canvas |
| `l` / `Right` | Move right 1 cell, clamped |
| `k` / `Up` | Move up 1 cell, clamped |
| `j` / `Down` | Move down 1 cell, clamped |
| `Space` | Set `crop_anchor` at the cursor when unset; clear it when set |
| `Enter` | Confirm the normalized candidate rectangle when an anchor exists; no-op without an anchor |
| `Esc` | Cancel the candidate and return to Normal, keeping the previous active crop |
| `x` / `Delete` | Clear the active crop for this tab and return to Normal |

The candidate rectangle is always normalized from `crop_anchor` and `crop_cursor`, so anchors may be set in any direction and 1x1, single-row, and single-column rectangles are valid. Resize clamps the cursor and anchor to the new visible canvas on the next movement or confirmation, and confirmation never produces an empty or out-of-grid rectangle. Confirmation stores the active crop, shows `crop <col>,<row> <cols>x<rows>` as a non-error status message, and exits to Normal; clearing shows `crop cleared`. All unlisted ordinary keys (including digits, `v`, `i`, `/`, `:`, `g`, `p`, `P`, `d`, `D`, `y`, `n`, `N`, `]`, `[`, `c`) are ignored in Crop mode. `Ctrl+C` keeps its global cancel/quit behavior, and global tab keys `Ctrl+t`/`Ctrl+n`/`Ctrl+p`/`Ctrl+w` exit Crop mode and clear temporary candidate state when they switch or close a tab.

Mouse capture is enabled only in Crop mode. Only left-button `Down`, `Drag`, and `Up` are accepted:

- `Down` inside the visible cast rect sets `crop_anchor` and `crop_cursor` to that cell; a `Down` outside the cast rect (including centered margins and bottom bar/HUD/timeline rows) is ignored and does not set an anchor.
- `Drag` updates `crop_cursor` only when an anchor exists, clamping host coordinates to the offset visible cast rect before converting to local cast cells.
- `Up` with an anchor updates/clamps the cursor, confirms the normalized rectangle, exits to Normal mode, and immediately disables mouse capture; `Up` without an anchor is ignored.
- Right/middle buttons, wheel events, and movement without a button are ignored. Keyboard and mouse can be mixed: `Space` then mouse drag/release or `Enter` confirms, and mouse `Down` replaces an existing anchor.

Leaving Crop mode (confirm, `Esc`, clear, tab switch/close, quit/panic) always disables terminal mouse capture. Normal/Visual/Command/Search modes never enable capture, so native terminal text selection and wheel behavior are unchanged there.

In Crop mode the bottom bar appends a `crop (<col>,<row>)` segment with the candidate dimensions `WxH` when an anchor is set (or `active WxH` when no candidate exists); this segment comes after the speed segment and before search/count segments and follows the same four-space and right-truncation rules. The rendered overlay draws active crops with single-line box outlines (`┌ ─ ┐ │ └ ┘`, `■` for 1x1), candidate crops with double-line outlines (`╔ ═ ╗ ║ ╚ ╝`, `╬` for 1x1), and the Crop-mode spatial cursor cell as inverse video; only boundary cells are drawn, so interior cells remain visible unchanged, clipped to the visible cast canvas. Active crops remain visible after exiting Crop mode until cleared or the tab resets.

## Count prefix

In Normal and Visual modes, `1`..`9` starts a count and further `0`..`9` digits append; a leading `0` without a pending count is ignored. Counts saturate at `u32::MAX` without overflowing. A pending count is shown at the end of the bottom bar as `    [{count}]`.

Any non-digit key consumes and clears the count. `Esc` with a pending count only clears the count and stays in the current mode. Entering `:` or `/` clears any pending count. Digits are ordinary text in Command and Search prompt modes.

## Search prompt

| Key | Action |
| --- | --- |
| printable characters | Append to the search pattern, including Unicode |
| `Backspace` | Delete the last character |
| `Esc` | Cancel and return to normal mode |
| `Enter` | Run search; empty input cancels |
| `Tab` / `Shift-Tab` | Ignored; search has no command completion or hint popup |

## Command mode

| Key | Action |
| --- | --- |
| printable ASCII | Append to the command buffer |
| `Backspace` | Delete the last character |
| `Tab` | Complete or cycle command/option/value candidates forward; opens/updates the hint popup |
| `Shift-Tab` (`BackTab`) | Cycle candidates backward |
| `Esc` | Cancel the command line, close the popup, return to normal mode |
| `Enter` | Execute the current command buffer text (including Tab-filled text) |

| Command | Aliases |
| --- | --- |
| `seek-forward [count]` | |
| `seek-back [count]` | |
| `frame-next [count]` | |
| `frame-prev [count]` | |
| `frame-end [count]` | |
| `gap-up [count]` | |
| `gap-down [count]` | |
| `search-next [count]` | `next` |
| `search-prev [count]` | `prev` |
| `undo [count]` | |
| `redo [count]` | |
| `write [path]` | `w` |
| `quit` | `q` |
| `q!` | |
| `write-quit` | `wq` |
| `wq!` | |
| `wqa` | |
| `tabnew [path]` | |
| `tab <n>` | |
| `tabnext` / `tabprev` | |
| `tabs` | |
| `tabclose[!]` | |
| `e <path>` | |
| `crop` / `crop <col,row,cols,rows>` / `crop clear` | |
| `seek <time>` | |
| `delete <from> <to>` | |
| `cut <from> <to>` | |
| `export-video [--speed <factor>] [--crop <col,row,cols,rows>] <path>` | |
| `export-frame [--crop <col,row,cols,rows>] <path>` | |
| `:export-cancel` | |
| `set [option [value]]` | |
| `speed [factor]` | |

Unknown commands (including interactive-only verbs such as `quick-export`, `crop-box`, `play-toggle`, `info-toggle`, `speed-up`, `speed-down`, `visual-toggle`, `delete-selection`, `cut-selection`, `yank-selection`, `paste-insert`, `paste-overwrite`, `search-prompt`) show `E: unknown command`; malformed or extra arguments show `E: invalid arguments`. `:crop`/`:crop <rect>`/`:crop clear` query/set/clear the active crop with the strict shared `col,row,cols,rows` parser (invalid specs keep the old crop and report a crop parse error), `:seek <time>` pauses and seeks (clamped to `[0, total_ms]`, invalid arguments report `E: invalid arguments`), and `:delete`/`:cut` accept two duration arguments, validate `0 <= from < to <= total_ms` with `invalid range: ...` errors, and otherwise behave exactly like Visual `d`/`D` (including undo/dirty/gaps/current time). All nonempty colon commands exit Visual to Normal; command-completion hints list these commands and `--crop`/`--speed` export options.

## Global

| Key | Action |
| --- | --- |
| `Ctrl+t` | New scratch tab |
| `Ctrl+n` | Next tab (cycles) |
| `Ctrl+p` | Previous tab (cycles) |
| `Ctrl+w` | Close current tab (refuses when dirty unless `:tabclose!`) |
| `Ctrl+C` | Cancel an active export and quit after cleanup/join; otherwise restore the terminal and quit immediately, discarding changes |

Tab switching always returns to Normal mode, clears prompts/completion/counts/messages and Crop-mode temporary state, disables Crop mouse capture, pauses playback, and forces a full redraw. During an active export the workspace is read-only: navigation/seeking (including `:seek`), playback, Visual movement, search, yank, Crop mode entry/movement/confirmation/clearing, `:crop`, `:set`, tab viewing/switching, and `:export-cancel` remain available; editing/saving/closing/quitting commands (including `:delete`/`:cut`) are refused with `E: read-only during export` (quit commands report `E: export in progress`), and starting another export with `E` or `:export-frame`/`:export-video` reports `E: export already running` even when `--crop` is supplied. See [usage.md](usage.md) for tab state isolation, shared register/config, dirty tracking, and quit protection.

## Gap ladder

| Index | Gap | Label |
| --- | --- | --- |
| 0 | `10ms` | `0.01s` |
| 1 | `100ms` | `0.1s` |
| 2 | `1000ms` | `1s` |
| 3 | `60000ms` | `1m` |
| 4 | `3600000ms` | `1h` |
| 5 | `86400000ms` | `1d` |

The default is index 2 (`1s`). Playback speed is controlled independently by `[`/`]` and `:speed` (see above); gap only controls `h`/`l` jumps. `h`/`l` move by `count * gap_ms` and clamp to `[0, total_ms]`; they do not skip idle ranges.

Frame stepping uses visible change points. Frame starts are `S = sorted(unique({0} ∪ change_times))`, where `change_times` are the timestamps whose events visibly change the screen, pen, size, or cursor. Frame `k` covers `[S[k], S[k+1])` in integer milliseconds, and the last frame covers `[S[last], total_ms]`. The current frame is the largest `k` with `S[k] <= current_ms`. `w` moves to `S[k + count]` (or `total_ms` when out of range), `b` moves to `S[max(k - count, 0)]`, and `e` moves to the end of frame `min(k + count - 1, last)`; `1e` is the current frame end. Zero-length last frames (when the last change point equals `total_ms`) end at `total_ms`.
