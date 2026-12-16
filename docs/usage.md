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

## Saving

Press `:` from normal mode:

- `:w` writes the current timeline atomically back to the opened path.
- `:q` exits without saving.
- `:wq` saves and exits.
- `Esc` cancels command input.

The command input accepts ASCII visible characters only. A save error keeps the editor open and shows the error in the bottom bar.
