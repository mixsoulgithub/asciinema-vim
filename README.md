# asciinema-vim

A terminal player and editor for asciicast v3 recordings with vim-like modes.

## Install

```bash
curl -LsSf https://raw.githubusercontent.com/mixsoulgithub/asciinema-vim/main/install.sh | sh
```

## Quick start

```bash
asciinema-vim examples/demo-80x20.cast
```

Press `Space` to play or pause, `h`/`l` to seek, `v` to select a range, `d` to cut, `:wq` to save and quit.

## Export

```bash
asciinema-vim screenshot demo.cast --at 11.123 -o frame.png
asciinema-vim sheet demo.cast --every 1s --cols 4 -o sheet.png
asciinema-vim video demo.cast --from 5 --to 15 -o clip.mp4
asciinema-vim video demo.cast --from 5 --to 15 -o clip.gif
asciinema-vim doctor --json
```

Screenshots, contact sheets, and GIFs are rendered and encoded natively in Rust. Only MP4 and WebM use ffmpeg for encoding. See [Export](docs/export.md).

## Docs

- [Usage](docs/usage.md)
- [Export](docs/export.md)
- [Inspect](docs/inspect.md)
- [Keybindings](docs/keybindings.md)
- [Format](docs/format.md)
- [Examples](docs/examples.md)
- [Limits](docs/limits.md)
- [Config](docs/config.md)
- [Verbs](docs/verbs.md)
- [Release guide](RELEASING.md)

## License

MIT, see [LICENSE](LICENSE).
