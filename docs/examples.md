# Examples

The repository includes one sample recording:

- `examples/demo-80x20.cast`: an 80x20 terminal recording over 5 seconds with attributes, ANSI colors, 256-color and truecolor values, wide characters, Chinese text, box drawing, and a screen clear.

## Play the sample

```bash
cargo build --release
./target/release/asciinema-vim examples/demo-80x20.cast
```

Try these actions:

1. `l` to jump to `1.000s` and see the colored lines.
2. `l` again to reach `2.000s` and see truecolor output.
3. `5l` to jump forward 5 gaps, or `k` then `l` to move one step up the gap ladder and jump by the new gap.
4. `3j` to move the gap down three ladder steps; `2k` moves it back up two steps.
5. `v`, `l`, `l`, `d` to cut the range from `2.000s` to `4.000s`; `2u` undoes two cuts and `2` followed by `Ctrl+R` redoes them.
6. `/needle` then `2n` to jump two cached search hits forward.
7. `G` to jump to the end, `gg` to jump to the beginning, and `50%` to jump to 50% of the total duration.
8. `:seek-forward 5` equals `5l`; `:gap-down 2` equals `2j`; `:next 2` equals `2n`; `:undo 2` equals `2u`.
9. `:w` to save the edited recording, or `:q` to exit without saving.

## Create a small test cast

A minimal asciicast v3 file:

```text
{"version":3,"term":{"cols":40,"rows":8}}
[0.000, "o", "hello\r\n"]
[0.500, "o", "\u001b[1;31mred\u001b[0m \u4e2d\u6587\r\n"]
[0.500, "r", "20x5"]
[0.500, "o", "resized\r\n"]
[0.500, "x", "0"]
```

Save it as `sample.cast` and open it with `asciinema-vim sample.cast`.
