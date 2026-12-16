# Keybindings

## Normal mode

| Key | Action |
| --- | --- |
| `Space` | Play or pause |
| `h` | Seek backward by the gap |
| `l` | Seek forward by the gap |
| `j` | Halve the gap and playback speed |
| `k` | Double the gap and playback speed |
| `v` | Pause and enter visual mode |
| `u` | Undo the last cut |
| `Ctrl+R` | Redo |
| `:` | Enter command mode |
| `/` | Enter search prompt |
| `n` | Repeat search forward |
| `N` | Repeat search backward |
| `q` | Quit |

## Visual mode

| Key | Action |
| --- | --- |
| `h` | Move the selection endpoint backward by the gap |
| `l` | Move the selection endpoint forward by the gap |
| `j` | Halve the gap |
| `k` | Double the gap |
| `/` | Search within the selected time section |
| `n` | Move the cursor to the next hit in the searched section |
| `N` | Move the cursor to the previous hit in the searched section |
| `d` | Cut the selected range and return to normal mode |
| `Esc` | Return to normal mode at the cursor time |
| `v` | Return to normal mode at the cursor time |

Other keys, including `Space` and `:`, are ignored in visual mode. `d` with an empty selection changes nothing.

## Search prompt

| Key | Action |
| --- | --- |
| printable characters | Append to the search pattern, including Unicode |
| `Backspace` | Delete the last character |
| `Esc` | Cancel and return to normal mode |
| `Enter` | Search forward; empty input cancels |

## Command mode

| Key | Action |
| --- | --- |
| printable ASCII | Append to the command buffer |
| `Backspace` | Delete the last character |
| `Esc` | Cancel and return to normal mode |
| `Enter` | Execute the command |

| Command | Action |
| --- | --- |
| `w` | Save the current timeline to the opened path |
| `q` | Quit without saving |
| `wq` | Save and quit |

Unknown commands show `E: unknown command` and return to normal mode. Save failures show `E: <message>`; the editor remains open.

## Global

| Key | Action |
| --- | --- |
| `Ctrl+C` | Restore the terminal and quit immediately from any mode |

## Gap limits

| Limit | Value |
| --- | --- |
| Initial gap | `1000ms` |
| Minimum gap | `10ms` |
| Maximum gap | `3600000ms` |
| Playback speed at 1000ms gap | `1x` |
