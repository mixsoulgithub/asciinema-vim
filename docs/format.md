# Format

`asciinema-vim` reads and writes asciicast v3 files.

## Input

The first line must be a JSON object containing:

- `version`: must be `3`
- `term.cols`: positive integer
- `term.rows`: positive integer

The raw first line is kept unchanged for saving. Other header fields are preserved in the raw header.

Following lines:

- Blank lines are ignored.
- Lines starting with `#` attach as comments before the next event; comments with no following event become trailing comments.
- Event lines are 3-element JSON arrays `[interval, code, data]`.
  - `interval` is seconds relative to the previous event as a non-negative number.
  - Absolute time is accumulated and rounded to milliseconds: `t_ms = round(cumulative_seconds * 1000)`.
  - Timestamps must be non-decreasing; equal timestamps are allowed.
  - `code` and `data` must be strings.
- Unknown event codes are preserved. Parsing errors include a 1-based line number.

Truncated tails from a crash or killed process are recovered on load:

- Trailing NUL bytes are stripped as truncation residue before the tail line is checked.
- Errors on the last non-empty line discard that line and anything after it: incomplete JSON, invalid field types or lengths, non-negative interval violations, backward timestamps, incomplete UTF-8, and a trailing `#` comment without a line ending. The incomplete comment is not kept in `trailing_comments`; earlier valid events and comments are kept.
- Trailing blank lines are ignored normally.
- Corruption in the middle of a file (an invalid line followed by another non-empty line) is never skipped; loading fails with `line N: ...`.
- The header is not recoverable: a missing header, non-object JSON, `version` other than 3, or invalid `term.cols`/`term.rows` still fails.
- Recovery only applies while loading. The source file is not rewritten until an explicit save (`:w` / `:wq`).

## Events

| Code | Meaning | Playback effect |
| --- | --- | --- |
| `o` | Output | Feed data to the virtual terminal |
| `i` | Input | Preserved; does not change the virtual terminal |
| `m` | Marker | Preserved; does not change the virtual terminal |
| `r` | Resize | Data is `"{cols}x{rows}"`; resize the virtual terminal |
| `x` | Exit | Preserved; does not change the virtual terminal |
| other | Unknown | Preserved; does not change the virtual terminal |

Invalid resize data reports an error during replay. The virtual terminal uses the header size with scrollback disabled, so snapshots contain only screen state.

## Output

Saving writes:

1. `header.raw` followed by a newline.
2. For each event:
   - each comment in `comments_before` followed by a newline;
   - `[interval, code_json, data_json]` followed by a newline, where `interval` is the difference from the previous event in seconds formatted with three decimal places and the strings are JSON-encoded.
3. Each trailing comment followed by a newline.

The file always ends with a newline. Event timestamps must be non-decreasing. Comments, unknown codes, and decoded string content are preserved; JSON string escapes may be normalized.

## Atomic save

Saving writes to a temporary file in the target directory whose name contains the original file name and the process id, flushes it, then renames it over the target. If writing or renaming fails, the temporary file is removed and the original file is left unchanged.

## Cutting

A cut removes events satisfying `start < t_ms <= end`. It computes `Frame(start)` and `Frame(end)` before modifying the event list:

- When events remain after `end`, a synthetic resize at `start` is inserted if the frame sizes differ, and a synthetic `o` event containing `ESC c` plus the `Frame(end)` dump is inserted if the frame dumps differ.
- Later events are shifted earlier by `end - start`.
- When nothing remains after `end`, no restore frame is inserted; the last removed `x` event is moved to `start` if one exists.

Each event stores an absolute `t_ms` in memory; relative intervals are computed only when writing.
