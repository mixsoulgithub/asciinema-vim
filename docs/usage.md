# Usage

```text
asciinema-vim <file.cast> [file.cast ...]
asciinema-vim --version
asciinema-vim --help
```

Non-interactive media export uses the same binary with a subcommand:

```bash
asciinema-vim screenshot demo.cast --at 11.123 -o frame.png
asciinema-vim video demo.cast --from 5 --to 15 -o clip.mp4
asciinema-vim video demo.cast --from 5 --to 15 -o clip.gif
asciinema-vim sheet demo.cast --every 1s --cols 4 -o sheet.png
asciinema-vim screenshot demo.cast --at 11.123 --crop 10,3,60,20 -o region.png
asciinema-vim video demo.cast --from 5 --to 15 --speed 2 --crop 10,3,60,20 -o region.mp4
asciinema-vim sheet demo.cast --every 1s --crop 10,3,60,20 -o region-sheet.png
asciinema-vim delete demo.cast --from 5 --to 10 -o trimmed.cast --json
asciinema-vim cut demo.cast --from 5 --to 10 -o compressed.cast --json
asciinema-vim doctor --json
```

Screenshots and GIFs are rendered and encoded natively in Rust without ffmpeg; MP4 and WebM send native-rendered RGBA frames to ffmpeg for encoding only. Options, `--crop`, timing semantics, themes, resize behavior, and doctor output are documented in [export.md](export.md). The non-interactive `delete` and `cut` subcommands mirror the TUI `d`/`D` timeline edits: both require `--from <time> --to <time> -o <out.cast>`, validate `0 <= from < to <= total_ms`, load the cast first (optionally warning about a recovered truncated tail on stderr), and write the result atomically through a same-directory temporary file; `--json` emits one summary object with schema `asciinema-vim.delete/1` (`mode: "gap-delete"`) or `asciinema-vim.cut/1` (`mode: "compress"`), input/output paths, range, old/new duration, and event counts. Output may be the same path as the input because loading completes before replacement.

Machine-readable cast checks use `inspect`, `dump`, `diff`, and `check` subcommands for statistics, cell-grid snapshots, screen diffs, and threshold assertions; see [inspect.md](inspect.md).

`asciinema-vim` opens one or more asciicast v3 recordings; the first file is the active tab and remaining files are opened as parked tabs. It starts paused at `0.000s`. The terminal enters alternate screen with raw input and restores it on exit, panic, confirmed quit commands, or `Ctrl+C`.

## Display layout and centering

The cast screen is drawn in the canvas area above the bottom bar, the optional HUD row, and the timeline bar. When the cast terminal is smaller than the canvas, it is centered independently on each axis: `x_off = (host_cols - vt_cols) / 2` when `vt_cols < host_cols` and `0` otherwise, and `y_off = (canvas_rows - vt_rows) / 2` when `vt_rows < canvas_rows` and `0` otherwise. Odd differences round the offset down, so the cast sits closer to the top-left and the extra cell stays on the right or bottom. On an axis where the cast is larger than the host it stays aligned at `0` and is cropped on that edge.

Cells outside the cast grid remain blank. The offset is recomputed from the current `vt.size()` on every frame, seek, and resize; resize events inside the recording update it automatically. The bottom bar, message/prompt lines, HUD row, timeline bar, and command-completion popup keep their normal host coordinates and are not shifted by the cast origin. Media export (`screenshot`, `video`, `sheet`, and TUI crop export) never uses this TUI offset and always renders the cast at its original Vt grid.

## Bottom bar

Normal mode shows the path, gap label, current time and total time, separated by four spaces:

```text
examples/demo-80x20.cast    1s    1.000s/5.000s
```

Visual mode shows the selected range and current cursor time:

```text
examples/demo-80x20.cast    1s    [1.000s-3.000s] 2.000s    3.000s/5.000s
```

A path under `$HOME` is displayed with `~`. The line is truncated from the right to the host width.

Times use a composite duration format with units `d`, `h`, `m`, `s` (1d = 24h, 1h = 60m, 1m = 60s, days are fixed 86400-second durations with no calendar or month/year conversion). Zero units are omitted. Seconds are shown with three decimal places when present; if the whole duration is zero it shows `0.000s`. Examples: `10ms` -> `0.010s`, `65s` -> `1m5.000s`, `1h5s` -> `1h5.000s`, `30d` -> `30d`.

When playback speed is not `1x`, the bar appends a speed segment such as `0.5x` or `2x` (formatted without trailing zeros). In Crop mode the bar appends a `crop (<col>,<row>)` segment with candidate `WxH` when an anchor exists (or `active WxH` otherwise). Segment order is: base bar (`path`, gap label, times), speed segment, crop segment, search segment, then count segment, all separated by four spaces. When speed is `1x` no speed segment is added and the bar is unchanged. The whole line is truncated from the right to the host width, so later segments disappear first on narrow terminals. Prompt, message, and status lines replace the base bar and do not include speed or crop segments.

When a search has hits, the bar appends `[{index}/{total}]`, or `[-/{total}]` when the current time is not a hit time. While a numeric count prefix is pending in Normal or Visual mode, the bar appends `    [{count}]`.

Command mode shows `:` and the input buffer, and the search prompt shows `/` and the input buffer. Temporary errors show `E: <message>` until the next key press.

On terminals at least 3 rows tall, one extra row below the bottom bar shows a color timeline bar for the full recording duration. The default background marks kept time, a dark red cell marks each deleted gap, a blue cell marks the Visual selection, and an inverse cell marks the current time position (marker overrides selection, which overrides gap). Every gap gets at least one column; remaining columns are allocated proportionally to kept segments, with a linear fallback when there are many gaps. When the host has fewer than 3 rows, the timeline bar is hidden and the single bottom bar keeps the last row.

## Frame statistics HUD

Pressing `i` in Normal mode toggles the active tab's frame statistics HUD; it is unbound in Visual mode, ignored in Command/Search prompts, ignores counts, and has no `:` command. The state and cache belong to each tab independently.

On terminals at least 4 rows tall while the HUD is enabled, the bottom layout uses three reserved rows plus the canvas: the bottom bar stays on the last row, the HUD occupies the row above it, the timeline bar occupies the row above the HUD, and the canvas loses one row. On terminals shorter than 4 rows the HUD is hidden but its enabled state and cache are retained and reappear when the terminal grows. The HUD line is truncated from the right to the host width and shows:

```text
f <k>/<count>  dt <ms>ms  changed <n>  cells <n>
```

`k` is the zero-based current frame index over the total frame count, based on the same visible change-point starts `S` used by `w`/`b`/`e` (`S = sorted(unique({0} union change_times))`). In Visual mode the HUD still uses the frame containing `current_ms`. `dt` is `S[k] - S[k-1]` in milliseconds; the first frame shows `dt 0ms`. `changed` is the number of cells that differ from the previous frame using the canonical cell signature (char, width, fg, bg, attrs) with wide tails skipped; the first frame shows `changed 0`. `cells` is the number of nonblank cells in the current frame, where blank means `width != 0`, character space, default fg/bg, and no attributes.

The metrics are computed synchronously on the first toggle for that tab and then looked up on seek/step/playback. Delete, cut, paste, undo, and redo invalidate the cache; it is recomputed on the next toggle or on the next rendered frame while the HUD remains enabled. Resizing does not invalidate the metrics.

## Crop box

Press `c` in Normal mode to enter Crop mode and draw a cell-aligned active crop for the current tab. Coordinates use 0-based cast terminal cells; a rectangle `(col,row,cols,rows)` denotes the closed cell interval `col..col+cols-1`, `row..row+rows-1`, includes the full pixels of all four boundary cells, and supports 1x1, single-row, and single-column rectangles. Confirmed active crops are shown with single-line box outlines (`■` for 1x1), candidate rectangles with double-line outlines (`╬` for 1x1), and the Crop-mode spatial cursor as an inverse cell; only boundary cells are drawn, interior cells remain visible unchanged, overlays are clipped to the visible cast canvas, never modify the recording's virtual terminal state, and are never included in exports.

Entering Crop mode pauses playback (keeping `current_ms`), ignores/clears any pending count, starts the spatial cursor at the active crop's top-left cell (`(0,0)` without a crop), and clears the candidate anchor. If the visible cast canvas is empty, the command reports `E: no visible canvas` and stays in Normal mode without pausing. While in Crop mode:

- `h`/`Left`, `l`/`Right`, `k`/`Up`, and `j`/`Down` move the cursor 1 cell, clamped to the visible canvas.
- `Space` sets the anchor at the cursor or clears an existing anchor.
- `Enter` confirms the normalized anchor-to-cursor rectangle when an anchor exists (no-op otherwise), stores it as the tab's active crop, shows `crop <col>,<row> <cols>x<rows>`, and returns to Normal mode.
- `Esc` cancels the candidate and keeps the previous active crop; `x`/`Delete` clears the active crop, shows `crop cleared`, and returns to Normal mode.
- Left-button mouse `Down` inside the visible cast rect sets both anchor and cursor; `Drag` moves the cursor while an anchor exists; `Up` clamps, confirms, and returns to Normal. `Down` outside the cast rect (including centered margins, bottom bar/HUD/timeline rows), `Up` without an anchor, other buttons, and wheel/move events are ignored. Keyboard and mouse can be mixed.
- Unlisted ordinary keys are ignored. Global `Ctrl+t`/`Ctrl+n`/`Ctrl+p`/`Ctrl+w` tab keys still switch/close tabs, exiting Crop mode and clearing temporary candidate state; mouse capture is enabled only in Crop mode and disabled immediately when leaving it.

The visible cast grid is `0..min(vt_cols, host_cols)` columns and `0..min(vt_rows, canvas_rows)` rows in cast-local coordinates, using the same layout rows as the renderer (including the HUD row rule); on the host terminal it is drawn at the centered origin from "Display layout and centering". Crop keyboard coordinates stay in cast-local cells. Mouse events arrive in host 0-based coordinates: `Down` must land inside the offset visible cast rect, and `Drag`/`Up` clamp host coordinates to that rect before converting to local cells, so dragging into a margin snaps to the cast edge. Resizing clamps the cursor and anchor to the new visible canvas on the next move or confirmation; `Enter`/mouse `Up` clamp to the visible cast grid and never create empty or out-of-grid rectangles. Active crops remain visible as an overlay after exiting Crop mode until cleared, the tab is closed, or the tab is reset (new tab or document replacement).

Active crops are session-only per-tab state and are not written to the cast; changing, confirming, or clearing a crop through Crop mode or `:crop` does not set dirty, create undo/redo entries, alter gaps/events, or touch the cast file. Closing a tab discards its crop; switching tabs preserves each tab's own active crop while clearing candidate state and returning to Normal; new tabs start with no crop. Crop mode remains available during export read-only periods, but an already-running export keeps the crop snapshot captured when it started and new exports are still rejected with `E: export already running`.

All TUI export entry points (Normal/Visual `E`, `:export-frame`, `:export-video`) use the active crop snapshot by default; `:export-frame --crop <rect>` and `:export-video --crop <rect>` use that rectangle for the task only without modifying the tab's active crop. Crop and speed are captured at task start, so changes during a running export affect only future tasks. The exported pixel rectangle is computed from the renderer cell size and padding as `round(padding + col * cell_w)` .. `round(padding + (col + cols) * cell_w)` and the same for rows, includes complete boundary cells, excludes the outer padding, and excludes all overlay box/cursor drawing. If the crop extends past the current Vt grid (for example after a resize), the render canvas expands to `max(base, right/bottom)` and fills extra cells with theme background, keeping output dimensions constant at the crop pixel size. For video, the base canvas still comes from `from_ms` and is then expanded/consistently cropped per frame; GIF keeps the exact crop pixel dimensions, while MP4/WebM pad odd crop dimensions with the theme background to even dimensions as in the CLI rules.

## Playback

The player starts stopped at `0.000s`; press `Space` to start. Reaching the end pauses at the total duration; pressing `Space` again restarts from zero.

Playback advances along the original recording timeline in source milliseconds at the configured speed. The gap only controls the `h`/`l` jump step.

The playback speed has five Normal-mode ladder steps: `0.25x`, `0.5x`, `1x` (default), `2x`, and `4x`. `]` (`speed-up`) moves one step up and `[` (`speed-down`) moves one step down; both ignore counts and are no-ops at the ladder endpoints. While a custom speed from `:speed` is not exactly on the ladder, `]`/`[` moves to the nearest strictly higher/lower ladder step, if any. Speed is a process-wide runtime setting (not stored per tab) and never changes events, timestamps, or the undo stack.

`:speed` without arguments queries the current speed and shows `1x`, `0.5x`, etc. as a temporary status message. `:speed <factor>` sets a positive decimal factor in the inclusive range `0.1..=16` (for example `:speed 0.5` or `:speed 2`) and shows the new value; non-decimal, out-of-range, or extra arguments report `E: invalid arguments`.

Source-time progression uses the anchor pair `(anchor_source_ms, anchor_wall)`: displayed source time is `anchor_source_ms + floor(wall_elapsed_ms * speed)`, clamped at `total_ms`. Reaching the end pauses at the total duration. Changing speed while playing re-anchors at the current displayed source time at that instant so the picture does not jump; changing speed while paused only updates the setting and leaves the position unchanged. Seek, frame stepping, entering Visual, and tab switching keep their existing pause/re-anchor rules, and changing the gap while playing does not change position, anchor, or speed. CLI `video` uses its explicit `--speed` (default `1.0`); interactive video exports snapshot playback speed at task start (Visual `E` and `:export-video` without `--speed`, or an explicit `:export-video --speed <factor>` override), and Normal `E`/`:export-frame` never apply speed. CLI `screenshot`/`sheet` and interactive frame exports do not scale time by playback speed.

The gap is a fixed six-step ladder:

| Index | Gap | Label |
| --- | --- | --- |
| 0 | 10ms | `0.01s` |
| 1 | 100ms | `0.1s` |
| 2 | 1000ms (default) | `1s` |
| 3 | 60000ms | `1m` |
| 4 | 3600000ms | `1h` |
| 5 | 86400000ms | `1d` |

`j` moves one step down and `k` moves one step up; at index 0 or 5 further steps are no-ops, and opposite steps within the ladder are strictly reversible. `h`/`l` move by `count * gap_ms` and clamp to `[0, total_ms]`; they do not skip idle ranges.

Frame stepping uses the visible change-point index. Frame starts are `S = sorted(unique({0} ∪ change_times))`, where `change_times` are timestamps whose events visibly change the screen, pen, size, or cursor. Frame `k` covers `[S[k], S[k+1])` in integer milliseconds and the last frame covers `[S[last], total_ms]`; the current frame is the largest `k` with `S[k] <= current_ms`. `w` moves to `S[k + count]` (or `total_ms` when out of range), `b` moves to `S[max(k - count, 0)]`, and `e` moves to the end of frame `min(k + count - 1, last)`, where `1e` is the current frame end. A zero-length last frame (last change point at `total_ms`) ends at `total_ms`.

Seeking while playing re-anchors at the new position and continues at the current speed; changing the gap while playing does not change the current position, playback anchor, or speed. Counts, Visual mode endpoint movement, frame stepping, and `:seek-forward` / `:seek-back` / `:frame-next` / `:frame-prev` / `:frame-end` all use the same seek action.

`G` seeks to the end of the recording, `gg` seeks to `0`, and `[count]%` seeks to `count` percent of `total_ms` (clamped to 0..100%). Without a count, `%` uses the default count 1. In Visual mode these motions move the cursor endpoint and keep the anchor.

## Count prefix

In Normal and Visual modes, digits before a verb form a `[count]` prefix:

- `1`..`9` starts a count; once a count is pending, `0`..`9` appends.
- `0` with no pending count is ignored.
- Counts accumulate with saturation at `u32::MAX`; they never overflow.
- `Esc` with a pending count only clears the count and stays in the current mode.
- Any non-digit key consumes and clears the pending count, even if the key is unbound or ignores count.
- Entering `:` or `/` clears the pending count.
- Digits are ordinary text in Command and Search input modes.

Count meanings:

- `seek-forward` / `seek-back`: distance is `count * gap_ms` (e.g. `5l` with a `1s` gap moves 5s; `5l` with a `1m` gap moves 5m), clamped to `[0, total_ms]`.
- `frame-next` / `frame-prev` / `frame-end`: move `count` frames forward, backward, or to the end of a frame; results clamp at the first and last frames as described above.
- `gap-up` / `gap-down`: move `count` steps up or down the gap ladder, clamped to indices 0..5.
- `info-toggle`, `speed-up`, `speed-down`, and `crop-box`: ignore count and execute once.
- `search-next` / `search-prev`: move `count` cached search hits. If fewer than `count` hits remain, the time and frame do not move and `E: pattern not found` is shown.
- `undo` / `redo`: repeat up to `count` times, stopping when the stack is empty.
- Other verbs ignore count and execute once.

## Editing

Press `v` while paused (or playing, which pauses first) to enter visual mode. The anchor is the current time; `h`/`l` move the cursor endpoint by the gap (multiplied by count), and `w`/`b`/`e` move it by frames while keeping the anchor fixed. Count is ignored for both deletion commands.

Press `d` to delete the selected range `(start, end]` while preserving total duration. Events at or before `start` are kept, events in `(start, end]` are removed, a synthetic RIS clear event is inserted at `start` so `[start, end)` renders a blank default terminal screen, and a synthetic restore event (with resize if needed) at `end` restores the original frame at `end`; events after `end` keep their timestamps. Deleting to the end leaves the final screen blank, retains the last `x` event at the total duration when present, and otherwise inserts a no-op marker event so total duration does not shrink. `current_ms` becomes `start`, the editor returns to normal mode, and the deleted range is recorded as a session-only gap for the timeline bar.

Press `D` to cut and compress the selected range `(start, end]`. Cutting removes events in the range, shifts later events earlier, and inserts synthetic resize or restore events at the cut point so the frame after the cut matches the original frame at the end of the selection. Cutting to the end keeps the last `x` event moved to the cut start. `current_ms` becomes `min(start, new total)` and the editor returns to normal mode. Session gaps within the cut range are clipped or dropped, and gaps after `end` shift earlier by the cut duration.

Press `y` in Visual mode to yank the selected segment `(start, end]` into the single in-process unnamed register. Yanking copies frame states at both ends and the selected events with timestamps relative to the selection start; it does not modify events, gaps, search state, or the undo stack, and an empty selection is a no-op that keeps Visual mode. `y` overwrites the previous register; the register is never saved to the cast or shared across processes.

In Normal mode, `p` inserts the yanked segment at `current_ms`: events at or before `current_ms` stay in place, later events shift by the segment duration, synthetic resize and RIS restore events switch to the segment start state and back to the original target state, total duration increases by the segment duration, and gaps starting after `current_ms` shift right while a gap crossing `current_ms` splits there. `P` overwrites the target interval `(current_ms, current_ms + duration]`: later events keep their original timestamps, the original target frame is restored at the interval end when it lies before the old total, and when the pasted segment reaches or passes the old end no target restore is inserted, the final frame is the segment end state, and total duration becomes `max(old_total, current_ms + duration)`; target gaps in the overwritten interval are clipped or removed (existing gaps stay unchanged when the overwrite extends the total). Both commands keep `current_ms` at the paste start, ignore counts, clear and rebuild the search/index cache and disable the saved timeline cache for the edited sequence, and show `E: nothing to paste` without changing anything when the register is empty. Visual mode does not bind `p` or `P`.

Typical combinations: select a range, `y`, move elsewhere and `p` to insert it or `P` to replace the target; use `d` to leave a blank gap and `P` to paste over that gap; use `D` to compress a range and then `y`/`p` in the compressed timeline.

Gap metadata is not written to the cast file: saving records the rendered blank frames through synthetic events, and reopening the file starts with no gap markers on the timeline bar. Saved pasted content is likewise represented only by the resulting synthetic and copied events.

`u` undoes deletions, cuts, and pastes and `Ctrl+R` redoes them, restoring both events and session gaps; both accept counts. Visual and command modes do not bind them.

## Interactive export

The editor can export the current tab's in-memory timeline (including unsaved deletions, gaps, and pastes) without reloading the source file. In Normal mode `:` opens the command line as before; in Visual mode `:` also opens the command line while preserving the anchor/cursor selection, `Esc` or empty `Enter` returns to the exact Visual state, and nonempty `Enter` executes the command and returns to Normal.

- Quick export keys: in Normal mode `E` exports the current frame at `current_ms` as `<cast-stem>-<time>.png`; in Visual mode `E` exports the selected range `[min(anchor, cursor), max(anchor, cursor)]` as `<cast-stem>-<from>-<to>.mp4`. Visual video export snapshots the current playback speed as its export speed (Normal-mode PNG export never applies speed, and the output filename has no speed suffix). Output is written to the active tab's cast directory using the cast path's file stem (`demo.cast` -> `demo`, `demo.v2.cast` -> `demo.v2`, relative paths stay relative to the same directory) and `format_duration` text without colons, for example `demo-11.123s.png`, `demo-1m5.000s-1m15.000s.mp4`, or `demo-1d.png`. `E` ignores counts (`3E` equals `E`), uses the same background worker, progress display, read-only rules, and atomic write as the commands below, and never exports the whole recording in Normal mode. An existing target file with the same derived name is overwritten atomically without confirmation; failure or cancellation removes the temporary file and leaves any old target untouched. Derived paths are not tilde-expanded. A scratch tab without a path (or a path without a nonempty file stem) reports `E: no file path`; an empty Visual selection reports `E: invalid export range: from must be less than to` and keeps Visual mode, anchor, and cursor unchanged; pressing `E` while an export is active or the workspace is read-only reports `E: export already running`. `quick-export` is not a colon command (`:quick-export` reports `E: unknown command`), and `E` in Command or Search prompts is an ordinary character.
- `:export-video [--speed <factor>] [--crop <col,row,cols,rows>] <path>` exports the whole current tab timeline `[0, total_ms]` in Normal mode, or the Visual selection `[min(anchor, cursor), max(anchor, cursor)]` in Visual mode (selection must be nonempty). Exactly one positional path is required; options and path may appear in any order. Without `--speed`, the export uses the playback speed at launch (`:speed`/`[`/`]` value); `--speed <factor>` explicitly overrides it, including `:export-video --speed 1 clip.mp4` to force normal speed while playback is non-1x. Speed is any positive finite decimal (no playback ladder 0.1..=16 cap); `0`, negative values, `NaN`, `inf`, and non-numeric values fail with an explicit invalid export speed error before entering read-only. `--crop <rect>` uses the shared strict `col,row,cols,rows` parser and overrides the active crop for this export only without changing the tab's active crop; explicit `--crop` and `--speed` may appear in any order around the single positional path. Duplicate options, missing values, unknown options, invalid crop/speed values, extra positional arguments, or missing path report an error before entering read-only or creating output. The extension selects `.gif`, `.mp4`, or `.webm`; rendering uses CLI defaults (theme/header, default 15 fps, fonts) and invalid extensions, empty timelines, or invalid ranges fail before entering read-only and create no output. Speed is snapshotted at task start just like crop; changing playback speed while the task runs affects only future exports, and too-tiny speeds that exceed the media frame limit fail in the worker as `E: export failed: <message>`.
- `:export-frame [--crop <col,row,cols,rows>] <path>` exports one frame using `.png`/`.jpg`/`.jpeg`/`.webp`: Normal uses `current_ms`, Visual uses `cursor_ms`. Like video export, explicit `--crop` overrides the active crop for this task only, accepts the path and option in either order, and invalid/duplicate/missing arguments fail before entering read-only; without `--crop` the active tab crop is snapshotted at task start.
- Exports run on a background worker and show progress/status in the bottom bar (`exporting video 42%` or `exporting frame`). Success shows `exported <path>`, failure shows `E: export failed: <message>`, and cancellation shows `export cancelled`. Output is written to a temporary file in the target directory and atomically renamed only on success; failures/cancellations remove the temporary file. `~` in output paths is expanded, and exports never overwrite the source `.cast` because extensions are validated.
- Only one export runs at a time; starting another reports `E: export already running`. The workspace is read-only while exporting: navigation/seeking/frame stepping/gap changes, playback, Visual mode movement, search/`n`/`N`, `y`, `:set`, `:crop`, `:seek`, tab viewing/switching, Crop mode entry/movement/confirmation/clearing, and `:export-cancel` are allowed. Editing commands (`d`, `D`, `:delete`, `:cut`, `p`, `P`, undo/redo), saves (`:w`, `:wq`, `:wqa`), `:tabnew`/`:e`/`:tabclose`/`Ctrl+t`/`Ctrl+w`, and quit commands are refused with `E: read-only during export` (quit commands report `E: export in progress`). Tab switching remains allowed and the task continues; completion/failure messages appear on whichever tab is active then. Running tasks use the active crop snapshot captured at start (or an explicit `--crop` override captured at start); later crop changes only affect new tasks.
- `:export-cancel` requests cancellation; the worker stops at the next frame/encoding boundary, terminates and reaps ffmpeg, removes the temporary output, and after joining the main thread clears read-only and shows `export cancelled`. During export `Ctrl+C` cancels and exits after cleanup/join; without an active export it immediately restores the terminal and quits.

## Tabs and dirty state

Multiple cast documents can be open as tabs in one process. Each tab owns its cast events/path, timeline position, gaps, undo/redo history, search pattern/hit cache, timeline index/cache flag, HUD enabled flag and frame-statistics cache, active crop rectangle, Visual endpoints, gap ladder index, dirty flag, and live-tail state/offset. The unnamed yank register, configuration (`:set`), and playback speed are shared across all tabs. Switching tabs saves the current position, resets mode to Normal, clears command/search prompts, completion, count/message state, and Crop-mode temporary cursor/anchor, disables Crop mouse capture, pauses playback, rebuilds replay at the tab's time, and forces the renderer to redraw from scratch. When more than one tab is open the bottom bar starts with `[i/N] name` and appends `*` when the active tab is dirty; `name` is the file name or `scratch`.

- `Ctrl-t` / `:tabnew` creates a new scratch tab (80x24, empty timeline, no path, shown as `scratch`), useful for pasting combinations.
- `:tabnew <path>` / `:e <path>` switches to an already-open path (canonical normalized comparison), loads an existing file into a new tab, or creates a new scratch tab bound to that path when the file does not exist; the parent directory must exist.
- `Ctrl-n` / `Ctrl-p` / `:tabnext` / `:tabprev` cycle tabs; `:tab <n>` switches 1-based with range errors; `:tabs` shows `> 1 name*  2 name` style status.
- `Ctrl-w` / `:tabclose` closes the current tab, refusing when dirty unless `:tabclose!` is used; closing the last tab exits the editor.

Editing commands `d`, `D`, `:delete`, `:cut`, `p`, `P`, undo, and redo mark the active tab dirty; `y`, search, seek/`:seek`, playback, `:set`, Crop mode, `:crop`, and export `--crop` changes do not. New tabs and document replacement start with no active crop; closing a tab discards its crop. `:w` saves the current tab (or `:w <path>` saves to a new path, updating the tab path and clearing dirty; `~` is expanded). Saving failures keep the tab dirty. Quit commands protect unsaved tabs: `:q`/`:quit` refuse while any tab is dirty, `:q!` discards all changes and exits, `:wq` saves the current tab and exits only when other tabs are clean (otherwise it refuses and suggests `:wqa` / `:wq!`), `:wq!` saves the current tab and discards other dirty tabs, and `:wqa` saves all dirty tabs in order, stopping at the first failure. `Ctrl+C` remains an immediate terminal-restore escape that discards changes. Saved files contain only events; gaps and the yank register are session-only.

## Live tail

Tabs opened from existing files in the TUI watch for append-only growth so a cast that is still being recorded (`asciinema rec`) updates while it is open. Scratch tabs, `:tabnew <path>` tabs for nonexistent files, and non-interactive subcommands do not enable live tail. Files that are empty or have an incomplete header still fail at open time with the normal load error; the editor does not wait for a header to appear. The live binding is captured per tab when the file is opened; `:w <other-path>` writes the tab under a new path without changing the live-bound path, and closing a tab discards its live state.

Only the active tab is polled, in the existing 33ms event loop with a 200ms throttle per tab. Each check stats the file (Unix device/inode, length, and modification time); no file contents are read when nothing changed. When the file grows, bytes are read from the last complete-line offset to EOF and only lines ending in a newline are parsed; an incomplete trailing line (including a multi-byte UTF-8 character split across appends) is left unconsumed until a later append completes it. Parsing uses the same line parser and cumulative-timestamp rules as full loading, including comments, trailing comments, unknown event codes, and timestamp ordering. A batch of new complete lines is applied atomically: a corrupt line anywhere in the batch rejects the whole batch, leaves the in-memory cast and offset unchanged, disables live for that tab, and shows one `E: live reload failed: ...` message. The header is never reparsed. If the initial load recovered a truncated tail or NUL residue, live starts at the start of the dropped tail; when later bytes complete that line, the recovered event is parsed exactly once without repeating the recovery message or dropping comments.

Applying growth on a clean tab updates events and `total_ms`, refreshes the timeline bar, invalidates the search hit cache and HUD statistics while retaining the last search pattern, and marks the in-memory timeline index stale; the disk timeline cache is disabled for live tabs and is never read or written by them. A tab is clean only when it has no unsaved edits (`!dirty`), no session gaps, and empty undo/redo stacks. Crop, speed, register, and HUD settings do not affect live eligibility. When the file grows on a non-clean tab (edited, dirty, has gaps, or has undo/redo history), live is disabled for that tab with one non-error `live paused: edited tab` status and all in-memory state is kept. File truncation, same-size rewrites (detected by metadata/hash when the header still matches), or replacement (inode change/header mismatch) count as an external rewrite: a clean tab is fully reloaded and current position/visual endpoints are clamped to the new duration; a non-clean tab stops live and keeps its memory content. Stat/read failures disable live once with `live stopped: cannot stat file` or `live stopped: cannot read file`.

While paused in Normal mode with `current_ms >=` the previous `total_ms`, appended events follow the live end: `current_ms` jumps to the new `total_ms` and the screen shows the latest frame. When reviewing an earlier position the current time and frame stay fixed while `total_ms` and the timeline grow. Visual, Crop, Command, and Search modes never auto-move `current_ms`, visual/crop cursors, or prompts even when parked at the old end; appending events at or before `current_ms` still re-seeks the current frame, while purely future events leave the current frame untouched. During playback, growth only raises `total_ms`; the existing playback clock continues and reaches the new end naturally. A clean tab continues to accept live appends while a background export is running, without cancelling the export or changing its snapshot; read-only editing restrictions are unchanged. Switching to a parked tab immediately checks its saved offset (bypassing the throttle once) and catches up on hidden growth; per-tab offsets and seeds are independent and parked tabs are not polled in the background. Normal append does not print a message; parse/read errors use the temporary error line and stopping due to edits uses the non-error status line.

## Search

Press `/` in normal mode to enter a literal search pattern. The pattern is case-sensitive and matches within a logical line: soft-wrapped physical rows are joined without a separator, while hard newlines separate logical lines so a single-line pattern cannot cross them. Wide character tails are skipped and styled text matches by its rendered characters. Empty input cancels the prompt.

`Enter` scans the whole timeline and caches every hit time where the total number of pattern occurrences on the screen increases after all events at that timestamp are applied. In normal mode it jumps to the first hit after the current time. `n` and `N` navigate the cached hit list using the count prefix (default 1); they do not rescan or mutate events. Search pauses playback and does not wrap at either end. A failed search leaves the current frame and time unchanged and shows `E: pattern not found`.

The last executed pattern is remembered for `n` and `N`; using them before any search shows `E: no previous search pattern`. After a deletion, cut, paste, undo, or redo, the hit cache is invalidated and rebuilt from the current event sequence on the next `n`/`N`. Visual mode ignores `/`, `n`, and `N`.

With a remembered pattern, all visible matches on the current frame are highlighted by toggling inverse video while preserving each cell's foreground, background, and other attributes. A match crossing a soft wrap highlights cells on every physical row it covers; highlighting does not change the virtual terminal state or the cast. Matches that have scrolled off screen are only reflected in the bottom bar hit count. The `screenshot`, `sheet`, and `video` export subcommands do not apply search highlighting.

## Commands

Press `:` from normal mode. The command line accepts ASCII visible characters only; `Backspace` deletes, `Esc` cancels, and `Enter` executes. Command names and aliases come from the verb registry, with an optional decimal count argument (default 1; non-negative integer; overflow saturates):

| Command | Aliases | Effect |
| --- | --- | --- |
| `:seek-forward [count]` | | Same as `[count]l` |
| `:seek-back [count]` | | Same as `[count]h` |
| `:frame-next [count]` | | Same as `[count]w` |
| `:frame-prev [count]` | | Same as `[count]b` |
| `:frame-end [count]` | | Same as `[count]e` |
| `:gap-up [count]` | | Same as `[count]k` |
| `:gap-down [count]` | | Same as `[count]j` |
| `:search-next [count]` | `:next` | Same as `[count]n` |
| `:search-prev [count]` | `:prev` | Same as `[count]N` |
| `:undo [count]` | | Same as `[count]u` |
| `:redo [count]` | | Same as `[count]Ctrl+R` |
| `:write [path]` | `:w` | Save the current tab atomically, optionally save-as path |
| `:quit` | `:q` | Quit when no tab is dirty |
| `:q!` | | Discard all changes and quit |
| `:write-quit` | `:wq` | Save current tab and exit if other tabs are clean |
| `:wq!` | | Save current tab, discard other tabs, and exit |
| `:wqa` | | Save all dirty tabs and exit |
| `:tabnew [path]` | | Open a scratch or file tab, or switch to existing path |
| `:tab <n>` | | Switch to 1-based tab number |
| `:tabnext` / `:tabprev` | | Cycle tabs |
| `:tabs` | | Show tab list and dirty markers |
| `:tabclose[!]` | | Close current tab, `!` discards unsaved changes |
| `:e <path>` | | Open/switch to file tab (same as `:tabnew <path>`) |
| `:crop` | | Query the active crop (`crop <col>,<row> <cols>x<rows>` or `no crop`) |
| `:crop <col,row,cols,rows>` | | Set the active crop without entering Crop mode |
| `:crop clear` | | Clear the active crop |
| `:seek <time>` | | Pause and seek to an absolute time, clamped to `[0, total_ms]` |
| `:delete <from> <to>` | | Delete `(from, to]` leaving a blank gap, same as Visual `d` |
| `:cut <from> <to>` | | Cut and compress `(from, to]`, same as Visual `D` |
| `:export-video [--speed <factor>] [--crop <col,row,cols,rows>] <path>` | | Export current tab or Visual selection to video |
| `:export-frame [--crop <col,row,cols,rows>] <path>` | | Export current frame to an image |
| `:export-cancel` | | Cancel the active background export |
| `:set [option [value]]` | | Query or set a runtime option |
| `:speed [factor]` | | Query or set playback speed (`0.1..=16`) |

Examples: `:seek-forward 5` equals `5l`, `:gap-down 2` equals `2j`, `:frame-next 2` equals `2w`, `:next 3` equals `3n`, `:undo 2` equals `2u`, `:speed 0.5` sets 0.5x playback, `:seek 1.5s` pauses at 1.5s, `:crop 10,3,60,20` sets the active crop, `:crop clear` removes it, `:delete 1s 2s` / `:cut 1s 2s` edit the timeline, `:w /tmp/out.cast` saves the current tab under a new path, and `:tabnew /tmp/scratch.cast` opens a new bound scratch tab. `:set` queries or updates options from the option registry documented in [config.md](config.md); the option registry is currently empty, so setting or querying any option reports `E: unknown option`. Successful `:set` queries and updates show a temporary non-error message in the bottom bar until the next key press; they do not change events, current time, or the undo stack, and never write back to the config file.

Colon command semantics:

- `:crop` queries the active tab's crop as `crop <col>,<row> <cols>x<rows>` in the status line, or `no crop`; `:crop <col,row,cols,rows>` uses the strict shared parser and sets `crop_rect` without entering Crop mode, pausing, moving `current_ms`, enabling mouse capture, marking dirty, or creating undo/redo entries; `:crop clear` clears it and shows `crop cleared`. Invalid specs/argument counts report an error and leave the active crop unchanged. Crops may extend beyond the current Vt/visible viewport and are then padded on export. `:crop` is allowed during export read-only and affects only future tasks.
- `:seek <time>` accepts exactly one duration (decimal seconds or composite `d`/`h`/`m`/`s`/`ms`), pauses playback, clamps to `[0, total_ms]`, seeks the replay, exits Visual to Normal, and clears pending count/`g` state; it does not change events, gaps, undo history, dirty state, crop, or speed. Search state/index cache are preserved. `:seek` is allowed during export read-only. Missing/extra/invalid arguments report `E: invalid arguments`.
- `:delete <from> <to>` and `:cut <from> <to>` accept exactly two duration arguments and reuse the Visual `d`/`D` execution path, including event transforms, session gap updates, `current_ms` placement (`start` for delete, `min(start, new total)` for cut), undo/redo entries, dirty marking, timeline-index invalidation, and replay position. Range validation requires `0 <= from < to <= total_ms`; malformed arguments report `E: invalid arguments`, while empty/reversed ranges report `E: invalid range: from must be less than to` and out-of-range ends report `E: invalid range: to exceeds recording duration`. Failures leave events/gaps/undo/dirty/current time unchanged and return to Normal. During export read-only both report `E: read-only during export`. Successful colon edits exit Visual to Normal and are undoable/redoable exactly like `d`/`D`.

Unknown commands (including interactive-only verbs such as `crop-box`, `play-toggle`, `info-toggle`, `speed-up`, `speed-down`, `visual-toggle`, `delete-selection`, `cut-selection`, `yank-selection`, `paste-insert`, `paste-overwrite`, `search-prompt`) show `E: unknown command`. Invalid counts, extra arguments, or arguments to commands that take none show `E: invalid arguments`. Save failures and invalid `:set` arguments show `E: <message>` and keep the editor open.

Config file discovery and CLI options are documented in [config.md](config.md).

## Command-line completion with hint popup

`:` command and `/` search share one prompt line editor: character insertion (Command accepts ASCII visible characters; Search accepts Unicode), `Backspace`, `Esc` cancel, `Enter` submit, and horizontal scrolling that keeps the tail of long input visible. Search does not perform command completion; `Tab` and `Shift-Tab` are ignored there.

In Command mode (`:`):

- `Tab` computes completion candidates dynamically from the verb registry and option registry; `Shift-Tab` cycles in reverse.
- First token candidates are all `colon_enabled` verb canonical names and aliases in registry order (canonical name followed immediately by its aliases), plus `set`. Matching is case-sensitive by the current token prefix.
- After `set `, the second token lists option names from the option registry; the registry is currently empty, so no option candidates are produced.
- After verbs taking `[count]`, there are no fixed argument candidates; the popup shows usage and summary, for example `seek-forward [count]  Seek forward by count gaps`.
- First-token candidates include all colon commands (`crop`, `seek`, `delete`, `cut`, `export-video`, `export-frame`, `export-cancel`, and the existing verbs/aliases). After `export-video` or `export-frame`, typing a `-`-prefixed token offers matching `--speed`/`--crop` (video) or `--crop` (frame) options that are not already present; command hints include the full usage with `--crop`/`--speed` options.

Tab behavior:

- With no candidates (and no matched verb/option hint), the buffer is unchanged and the popup stays closed.
- With one candidate, the current token is replaced by that candidate; command names and option names append one trailing space, boolean values do not.
- With multiple candidates, the first Tab completes the current token to the longest common prefix and opens the popup highlighting the first candidate. The next Tab applies the selected candidate and advances; further Tabs cycle candidates, replacing the current token (including the auto-appended space) instead of appending more spaces. `Shift-Tab` moves backward.
- After completing an option name, the next Tab transitions to that option's value context when the option defines one.
- Typing a character or pressing `Backspace` refreshes candidates while the popup is open, preserving the selected candidate by value when it still matches; if nothing matches and there is no command/option hint, the popup closes.
- `Enter` always executes the current buffer text (including text filled by Tab); `Esc` cancels the whole command line. Successful, failed, or cancelled commands all close the popup.

The hint popup floats over the recording area immediately above the bottom input line, never obscuring the input line. It lists candidate rows (`name` plus summary/usage/current value) with the selected row highlighted and a detail line for the selected candidate or command/option hint. Width is capped by host width with right truncation; height is capped by available rows and 8 lines, scrolling around the selected candidate. On tiny terminals where no line fits, the popup is hidden without affecting input. Closing the popup restores the underlying frame through normal grid diff redraw.

Examples:

```text
:frame-next 2
:frame-end
:seek-forward 5
```

Typing `:set` then `Tab` completes `set `; because the option registry is empty, the next `Tab` has no candidates to show.
