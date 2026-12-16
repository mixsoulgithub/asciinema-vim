# asciinema-vim

A terminal player and editor for [asciicast v3](https://docs.asciinema.org/manual/asciicast/v3/) recordings, with vim-like modes.

Open a recording, scrub the timeline, select a time range in visual mode, cut it, undo or redo the edit, and write the result back as a valid asciicast v3 file.

## Install

```bash
curl -LsSf https://raw.githubusercontent.com/mixsoulgithub/asciinema-vim/main/install.sh | sh
```

The installer downloads the release archive for Linux x86_64 or macOS, verifies its SHA-256 checksum, and installs `asciinema-vim` into `~/.local/bin`. Override the directory with `--dir <path>` or `ASCIINEMA_VIM_INSTALL_DIR`.

## Build

Requires Rust 2021 edition.

```bash
cargo build --release
./target/release/asciinema-vim examples/demo-80x20.cast
```

## Usage

```bash
asciinema-vim <file.cast>
```

The player starts paused at `0.000s`. The bottom bar shows the file path, the current gap, and the current and total time.

```text
examples/demo-80x20.cast    1s    0.000s/5.000s
```

### Normal mode

| Key | Action |
| --- | --- |
| `Space` | Play or pause |
| `h` / `l` | Seek backward / forward by the current gap |
| `j` / `k` | Halve / double the gap and playback speed |
| `v` | Enter visual mode |
| `u` | Undo the last cut |
| `Ctrl+R` | Redo |
| `:` | Enter command mode |
| `q` | Quit |

The gap starts at `1s`, with a minimum of `10ms` and a maximum of `3600000ms`. Playback speed follows the gap (1000ms is 1x). Seeking while playing keeps playback running from the new position.

### Visual mode

`v` pauses playback and anchors the selection at the current time.

| Key | Action |
| --- | --- |
| `h` / `l` | Move the selection endpoint |
| `j` / `k` | Adjust the gap |
| `d` | Cut the selected time range |
| `Esc` / `v` | Return to normal mode |

The bottom bar shows the selected range:

```text
examples/demo-80x20.cast    1s    [1.000s-3.000s] 2.000s    3.000s/5.000s
```

Cutting removes events in `(start, end]`, shifts later events earlier, and inserts restore events at the cut point so the frame after the cut matches the original frame at the end of the selection.

### Command mode

Press `:` in normal mode.

| Command | Action |
| --- | --- |
| `:w` | Atomically write the current timeline back as asciicast v3 |
| `:q` | Quit without saving |
| `:wq` | Save and quit |
| `Esc` | Cancel command input |

The command input accepts ASCII visible characters only. Save errors are shown temporarily in the bottom bar.

## Format support

- asciicast v3 input and output
- Output, input, marker, resize, exit, and unknown event codes are preserved
- Comments before events and trailing comments are preserved
- Header JSON is written back verbatim
- Written event intervals use seconds with three decimal places
- Saves use a temporary file and rename in the target directory
- Resize events are applied during playback and reconstruction

## Release notes

See [CHANGELOG.md](CHANGELOG.md). Maintainers cut releases with `scripts/release`; see [RELEASING.md](RELEASING.md).

## License

MIT, see [LICENSE](LICENSE).
