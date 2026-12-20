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
| `gap-up` | `k` | `k` | Move gap up `count` ladder steps |
| `gap-down` | `j` | `j` | Move gap down `count` ladder steps |
| `play-toggle` | `Space` | | Ignore count |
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

Normal mode has no `d`, `D`, `y`, or `Ctrl+R` binding. Visual mode ignores unlisted keys, including `Space`, `/`, `n`, `N`, `u`, `Ctrl+R`, `p`, and `P`. In Visual mode `:` opens the command prompt while preserving the anchor/cursor selection; `Esc` or empty `Enter` returns to the original Visual state, and executing a nonempty command exits to Normal. Tab keys `Ctrl+t`, `Ctrl+n`, `Ctrl+p`, and `Ctrl+w` are global and work from any mode. `g` is a two-key prefix: `gg` goes to the beginning; pressing `g` followed by any other key cancels the prefix and ignores that key. `50%` jumps to 50% of the total duration, `150%` clamps to the end. In Visual mode these motions move the cursor endpoint and keep the anchor.

In Visual mode, `d` deletes `(start, end]` while preserving the total timeline duration: the deleted range shows a blank default terminal screen, and frames at and after `end` match the original timeline. `D` performs the legacy compressed cut, removing the range and shifting later events earlier. Both exit Visual mode and set `current_ms` to `start`; counts are ignored.

Also in Visual mode, `y` copies the selected segment `(start, end]` into the session unnamed register and exits Visual mode without changing events, gaps, search state, or undo history; an empty selection is a no-op and keeps Visual mode. In Normal mode, `p` inserts the yanked segment at the current time (shifting later events and increasing total duration), while `P` overwrites the target interval starting at the current time (restoring the original target frame at its end, or extending total duration when past the end). Both ignore counts. Pasting with an empty register shows `E: nothing to paste` and changes nothing. The register lives only in the current process and is never written to the cast.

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
| `export-video <path>` | |
| `export-frame <path>` | |
| `export-cancel` | |
| `set [option [value]]` | |

Unknown commands show `E: unknown command`; malformed or extra arguments show `E: invalid arguments`.

## Global

| Key | Action |
| --- | --- |
| `Ctrl+t` | New scratch tab |
| `Ctrl+n` | Next tab (cycles) |
| `Ctrl+p` | Previous tab (cycles) |
| `Ctrl+w` | Close current tab (refuses when dirty unless `:tabclose!`) |
| `Ctrl+C` | Cancel an active export and quit after cleanup/join; otherwise restore the terminal and quit immediately, discarding changes |

Tab switching always returns to Normal mode, clears prompts/completion/counts/messages, pauses playback, and forces a full redraw. During an active export the workspace is read-only: navigation, playback, Visual movement, search, yank, `:set`, tab viewing/switching, and `:export-cancel` remain available; editing/saving/closing/quitting commands are refused with `E: read-only during export` (quit commands report `E: export in progress`). See [usage.md](usage.md) for tab state isolation, shared register/config, dirty tracking, and quit protection.

## Gap ladder

| Index | Gap | Label |
| --- | --- | --- |
| 0 | `10ms` | `0.01s` |
| 1 | `100ms` | `0.1s` |
| 2 | `1000ms` | `1s` |
| 3 | `60000ms` | `1m` |
| 4 | `3600000ms` | `1h` |
| 5 | `86400000ms` | `1d` |

The default is index 2 (`1s`). Playback is always fixed at 1x; gap only controls `h`/`l` jumps. `h`/`l` move by `count * gap_ms` and clamp to `[0, total_ms]`; they do not skip idle ranges.

Frame stepping uses visible change points. Frame starts are `S = sorted(unique({0} ∪ change_times))`, where `change_times` are the timestamps whose events visibly change the screen, pen, size, or cursor. Frame `k` covers `[S[k], S[k+1])` in integer milliseconds, and the last frame covers `[S[last], total_ms]`. The current frame is the largest `k` with `S[k] <= current_ms`. `w` moves to `S[k + count]` (or `total_ms` when out of range), `b` moves to `S[max(k - count, 0)]`, and `e` moves to the end of frame `min(k + count - 1, last)`; `1e` is the current frame end. Zero-length last frames (when the last change point equals `total_ms`) end at `total_ms`.
