# Usage

```text
asciinema-vim <file.cast>
asciinema-vim --version
asciinema-vim --help
```

`asciinema-vim` opens an asciicast v3 recording and starts paused at `0.000s`. The terminal enters alternate screen with raw input and restores it on exit, panic, `q`, `:q`, `:wq`, or `Ctrl+C`.

## Bottom bar

Normal mode shows the path, gap, current time and total time, separated by four spaces:

```text
examples/demo-80x20.cast    1s    1.000s/5.000s
```

A path under `$HOME` is displayed with `~`. The line is truncated from the right to the host width.

Visual mode shows the selected range and current cursor time:

```text
examples/demo-80x20.cast    1s    [1.000s-3.000s] 2.000s    3.000s/5.000s
```

Command mode shows `:` and the input buffer. Temporary errors show `E: <message>` until the next key press.

## Playback

The player starts stopped at `0.000s`; press `Space` to start. Reaching the end pauses at the total duration; pressing `Space` again restarts from zero.

The gap controls both timeline jumps and playback speed. The default is `1s` (1x speed), with a minimum of `10ms` and a maximum of `3600000ms`.

- `h` / `l` move backward or forward by the gap, clamped to the timeline.
- `j` halves the gap and speed; `k` doubles them.
- Seeking while playing keeps playback running from the new position.
- Playback speed changes while playing re-anchor at the current position without jumping.
- Recorded events play on their original timeline at the chosen speed.

## Editing

Press `v` while paused (or playing, which pauses first) to enter visual mode. The anchor is the current time; `h`/`l` move the cursor endpoint. Press `d` to cut the selected range `(start, end]`.

Cutting removes events in the range, shifts later events earlier, and inserts synthetic resize or restore events at the cut point so the frame after the cut matches the original frame at the end of the selection. Cutting to the end keeps the last `x` event moved to the cut start. `current_ms` becomes `min(start, new total)` and the editor returns to normal mode.

`u` undoes the last cut and `Ctrl+R` redoes it. Visual and command modes ignore both keys.

## Search

Press `/` in normal mode to enter a literal search pattern. The pattern is case-sensitive and matches within a logical line: soft-wrapped physical rows are joined without a separator, while hard newlines still separate logical lines so a single-line pattern cannot cross them. Wide character tails are skipped and styled text matches by its rendered characters. Empty input cancels the prompt.

`Enter` scans the whole timeline and caches every hit time where the total number of pattern occurrences on the screen increases after all events at that timestamp are applied. In normal mode it jumps to the first hit after the current time. Pressing `n` and `N` only navigates the cached hit list backward and forward in time; it does not mutate events or history. Search pauses playback and does not wrap at either end. A failed search leaves the current frame and time unchanged and shows `E: pattern not found`.

The bottom bar shows the hit list size and current hit index, for example `[2/3]`, or `[-/3]` when the current time is not a hit time.

In visual mode, `/` searches only the selected time section `[start, end]`. The visual anchor stays fixed, the cursor moves to the first hit in the section, and `n`/`N` move the cursor among hits in that section while remaining in visual mode, so the selected time range can be cut with `d`.

The last executed pattern is remembered for `n` and `N`; using them before any search shows `E: no previous search pattern`. After a cut, undo, or redo, the hit cache is invalidated and rebuilt from the current event sequence on the next `n`/`N`.

## Saving

Press `:` from normal mode:

- `:w` writes the current timeline atomically back to the opened path.
- `:q` exits without saving.
- `:wq` saves and exits.
- `Esc` cancels command input.

The command input accepts ASCII visible characters only. A save error keeps the editor open and shows the error in the bottom bar.
