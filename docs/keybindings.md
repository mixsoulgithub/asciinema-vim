# Keybindings

## Verb keys

Normal and Visual keys share one verb registry:

| Verb | Normal | Visual | Count meaning |
| --- | --- | --- | --- |
| `seek-forward` | `l` | `l` | Move forward by `count * gap_ms` |
| `seek-back` | `h` | `h` | Move backward by `count * gap_ms` |
| `gap-up` | `k` | `k` | Move gap up `count` ladder steps |
| `gap-down` | `j` | `j` | Move gap down `count` ladder steps |
| `play-toggle` | `Space` | | Ignore count |
| `visual-toggle` | `v` | `v` / `Esc` | Ignore count |
| `cut-selection` | | `d` | Ignore count |
| `undo` | `u` | | Repeat up to `count` times |
| `redo` | `Ctrl+R` | | Repeat up to `count` times |
| `search-prompt` | `/` | | Ignore count |
| `search-next` | `n` | | Move `count` hits forward |
| `search-prev` | `N` | | Move `count` hits backward |
| `command-prompt` | `:` | | Ignore count |

Normal mode has no `d` binding. Visual mode ignores unlisted keys, including `Space`, `:`, `/`, `n`, `N`, `u`, and `Ctrl+R`.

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

## Command mode

| Key | Action |
| --- | --- |
| printable ASCII | Append to the command buffer |
| `Backspace` | Delete the last character |
| `Esc` | Cancel and return to normal mode |
| `Enter` | Execute the command |

| Command | Aliases |
| --- | --- |
| `seek-forward [count]` | |
| `seek-back [count]` | |
| `gap-up [count]` | |
| `gap-down [count]` | |
| `search-next [count]` | `next` |
| `search-prev [count]` | `prev` |
| `undo [count]` | |
| `redo [count]` | |
| `write` | `w` |
| `quit` | `q` |
| `write-quit` | `wq` |

Unknown commands show `E: unknown command`; malformed or extra arguments show `E: invalid arguments`.

## Global

| Key | Action |
| --- | --- |
| `Ctrl+C` | Restore the terminal and quit immediately from any mode |

## Gap ladder

| Index | Gap | Label |
| --- | --- | --- |
| 0 | `10ms` | `0.01s` |
| 1 | `100ms` | `0.1s` |
| 2 | `1000ms` | `1s` |
| 3 | `60000ms` | `1m` |
| 4 | `3600000ms` | `1h` |
| 5 | `86400000ms` | `1d` |

The default is index 2 (`1s`). Playback is always fixed at 1x; gap only controls `h`/`l` jumps.
