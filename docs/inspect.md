# Cast inspection

Non-interactive, machine-readable cast checks live under four subcommands:

```bash
asciinema-vim inspect <cast> [--json] [--frame-gap-ms <MS>]
asciinema-vim dump <cast> --at <t>[,<t>...] [--json] [--format json|text|ansi] [--frame-gap-ms <MS>]
asciinema-vim diff <cast> --from <t1> --to <t2> [--json] [--limit <N>]
asciinema-vim diff <castA> <castB> --at <t> [--json] [--limit <N>]
asciinema-vim check <cast> [--json] [--frame-gap-ms <MS>]
    [--min-fps <F>] [--max-frame-gap-ms <M>]
    [--max-changed-cells <N>] [--max-to-blank-cells <N>]
    [--forbid-blank-frames]
```

Times are decimal non-negative seconds (`12.5`) and are clamped to `[0, total_ms]`, the same as `screenshot --at`. `--at` may be repeated and each value may also be a comma-separated list. JSON goes only to stdout; recovery warnings and errors go to stderr. Exit codes are `0` on success, `1` for argument/IO/parse errors, and `2` when `check` finds a rule violation.

## Frame model

A cast event has an absolute timestamp `t_ms` (the v3 delta intervals are accumulated by the loader). Frames are formed by walking events in order: adjacent events whose timestamp difference is `<= frame_gap_ms` (default `0`) belong to the same frame. The frame timestamp is the timestamp of the last event in that group. All events in the group are applied to the virtual terminal, then the screen is captured once. With the default gap, only events sharing the same timestamp are merged; a larger gap also merges short bursts into one frame.

`dump` and `diff` select `Frame(t)` exactly by absolute time: all events with `t_ms <= t` are applied. `dump` accepts `--frame-gap-ms` but does not change that exact selection.

## Cell model

Every physical screen cell has one canonical signature used by `inspect`, `dump`, and `diff`:

- `ch` (a string; empty for a wide-character tail),
- `width` (`1`, `2` for a wide head, `0` for a wide tail),
- `fg` and `bg`: `null` for the default color, `"idx:<n>"` for an indexed color, `"#rrggbb"` for RGB,
- `attrs`: a lexicographically sorted array drawn from `blink`, `bold`, `faint`, `inverse`, `italic`, `strikethrough`, `underline`.

Cells with `width == 0` (wide tails) are skipped in comparisons. A cell is blank when `width != 0`, `ch == " "`, `fg`/`bg` are both null, and `attrs` is empty.

## inspect

`inspect` replays events once sequentially, keeps only the previous and current screen grids (plus per-frame numeric series), and reports:

- `cast`: path, header cols/rows, duration, file size, event counts, output data bytes, recovery flag.
- `events.per_second`: total events divided by duration in seconds.
- `frames`: frame count, `frames.count / duration`, frame-to-frame gap percentiles (`p50`/`p95`/`p99`/`max`, nearest-rank over sorted values), and the frame/time of the largest gap.
- `cell_changes`: changed-cell counts between consecutive frames (`compared = frames - 1`), their percentiles, maximum with frame/time, nonzero transition count, and the maximum number of nonblank-to-blank cells with its frame/time.
- `screen`: nonempty cell counts for the initial, final, min, and max states; frame indices of blank frames after any nonempty frame; resize events with their event time and new size.
- `chars`: distinct non-space characters on the final screen and up to 10 most frequent characters.
- `colors`: distinct non-default foreground/background colors on the final screen.

The `--json` document has `"schema": "asciinema-vim.inspect/1"`. Without `--json`, a short `key: value` summary is printed.

## dump

`dump --at <t>` captures the complete screen grid at the clamped time:

- `--format json` (same as `--json`) emits one object for a single time, or an array of objects in the requested order for multiple times. Each object has `"schema": "asciinema-vim.dump/1"`, `at_ms`, `cols`, `rows` (the row-major array of cell rows), and `cursor` (`row`, `col`, `visible`).
- `--format text` (default) prints characters only, keeping column alignment and skipping wide tails; trailing spaces are trimmed. Only one time is allowed.
- `--format ansi` prints the replayable `Vt::dump()` snapshot. Only one time is allowed.

## diff

One cast compares `Frame(from)` with `Frame(to)`; two casts compare `Frame(at)` from each. If the effective grids differ in cols or rows, the command fails with exit code `1`.

JSON (`"schema": "asciinema-vim.diff/1"`) reports `from`/`to` metadata, `changed_cells`, `changed_rows`, `by_kind`, `truncated`, and `cells`. `by_kind` counts changed cells per dimension independently: `char`, `fg`, `bg`, `attrs`, plus directional `nonblank_to_blank` and `blank_to_nonblank` transitions. `--limit` defaults to `200` and caps `cells`; `--limit 0` lists all changed cells. `truncated` is true when cells were omitted.

## check

`check` runs the same analysis as `inspect` and evaluates optional thresholds:

| Rule | Violation condition |
| --- | --- |
| `min_fps` | `frames.count / (duration_ms / 1000.0)` is below `--min-fps` |
| `max_frame_gap_ms` | any adjacent-frame gap is above `--max-frame-gap-ms` |
| `max_changed_cells` | any frame changes more cells than `--max-changed-cells` from the previous frame |
| `max_to_blank_cells` | any frame turns more nonblank cells blank than `--max-to-blank-cells` from the previous frame |
| `forbid_blank_frames` | after a frame with nonzero nonempty cells, a later frame has zero nonempty cells |

Each violation records `rule`, `frame`, `time_ms`, `value`, and `threshold`. `--json` (`"schema": "asciinema-vim.check/1"`) contains `ok`, `thresholds`, `violations`, and `metrics` with the same structure as `inspect` minus the schema field. Without thresholds, an empty cast passes with `ok: true`. Text output is `OK` or one violation summary per line.
