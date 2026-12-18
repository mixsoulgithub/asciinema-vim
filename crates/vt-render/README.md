# vt-render

Standalone terminal cell grid to RGBA frame rasterizer.

`vt-render` consumes an abstract cell grid (`Screen`) and produces RGBA8 frames. It
depends only on `fontdb`, `swash`, `tiny-skia`, and optionally `image` for image
encoding helpers. It has no dependency on a terminal emulator, asciicast format,
application state, process spawning, network, or environment probing.

## Usage

```rust
use vt_render::{
    Attrs, CellView, Grid, RenderOptions, Renderer,
};

fn main() -> Result<(), String> {
    let mut grid = Grid::new(20, 3);
    let mut cell = CellView::new('H');
    cell.attrs = Attrs { bold: true, ..Attrs::default() };
    grid.set_cell(0, 0, cell);
    grid.set_cursor(0, 2, true);

    let mut renderer = Renderer::new(RenderOptions::default())?;
    let frame = renderer.render(&grid)?;
    assert_eq!(frame.pixels.len(), (frame.width * frame.height * 4) as usize);
    Ok(())
}
```

With the default `encode` feature:

```rust
let png_bytes = vt_render::encode::encode_png(&frame)?;
vt_render::encode::save(&frame, "frame.png")?;
```

## API surface

- `Color::{Indexed(u8), Rgb(u8, u8, u8)}`, `Rgb`, `Theme`.
- `Attrs`, `CellView`, `CursorView`, `Screen`.
- `RenderOptions`, `RgbaFrame`, `Renderer`.
- `Grid`: simple owned `Screen` implementation for examples and tests.
- `Renderer::new`, `Renderer::render`, `Renderer::render_into`,
  `Renderer::cell_size`, `Renderer::frame_size`, `Renderer::options`,
  `Renderer::glyph_cache_len`.
- `encode` module (feature `encode`, enabled by default):
  `encode_png`, `encode_jpeg`, `encode_webp`, `encode`, `save`,
  `EncodeFormat`. WebP uses lossless encoding from the `image` crate; JPEG
  quality defaults to 90 in `encode`/`save`.

The caller supplies cells; the renderer only draws them. An avt/terminal adapter
belongs to the host application, not this crate.

## Rendering behavior

- Cell width comes from the primary monospace font advance; row height is
  `font_size_px * line_height`; padding is added on all four sides.
- Every cell is positioned from `(col * cell_w, row * cell_h)`, so text never
  drifts from accumulated shaping advances.
- `width = 2` cells occupy two columns and their following `width = 0` tail cell
  is skipped. Other `width = 0` cells are skipped. Wide glyphs are clipped to
  their cell span.
- Spaces and whitespace-only cells draw background/attributes only.
- `None` foreground/background use `Theme.fg`/`Theme.bg`.
- `Indexed(0..=15)` uses `Theme.palette`; `Indexed(16..=255)` uses the xterm
  256-color cube and grayscale ramp; `Rgb` passes through directly.
- `inverse` swaps foreground and background; `faint` mixes foreground toward the
  effective background; `blink` is rendered statically as normal text.
- `bold` and `italic` select bold/italic/oblique faces when available and use
  synthetic embolden/skew otherwise.
- `underline` and `strikethrough` are drawn with tiny-skia in the text color.
- Common box-drawing characters (light, heavy, and rounded corners, including
  junctions) are drawn with tiny-skia line segments so adjacent cells connect
  independently of font glyph coverage.
- `draw_cursor` plus `CursorView.visible` draws a reverse-video block on the
  cursor cell. Out-of-range positions are clamped to the grid. A cursor on a
  wide-character tail highlights the wide head cell.
- `supersample = 1` renders directly. `supersample > 1` renders at an integer
  multiple then downsamples with an integer area (box) filter for high-quality
  anti-aliasing.
- Missing glyphs are skipped after primary and fallback lookup; out-of-range
  screen queries return defaults; malformed input does not panic.
- Color emoji fonts use swash's color outline/color bitmap paths and fall back
  to monochrome outline rendering when color tables are unavailable.

## Default font families

`RenderOptions::default()` uses the following lists (`DEFAULT_FONT_FAMILIES`,
`DEFAULT_FALLBACK_FAMILIES`).

Primary:

1. `JetBrainsMono Nerd Font Mono`
2. `JetBrainsMonoNL Nerd Font Mono`
3. `DejaVu Sans Mono`
4. `Noto Sans Mono`
5. `Liberation Mono`
6. `Menlo`
7. `Consolas`
8. `monospace`

Fallback:

1. `Noto Sans CJK SC`
2. `Noto Sans CJK JP`
3. `Noto Sans Mono CJK SC`
4. `WenQuanYi Micro Hei`
5. `PingFang SC`
6. `Hiragino Sans GB`
7. `Microsoft YaHei`
8. `Noto Color Emoji`
9. `Apple Color Emoji`
10. `Segoe UI Emoji`
11. `Noto Sans Symbols 2`
12. `Noto Sans Symbols`
13. `DejaVu Sans`
14. `Noto Sans`
15. `Liberation Sans`

Fonts are discovered from the system via `fontdb::Database::load_system_fonts`.
No fonts are downloaded at build or run time. If no primary family resolves,
`Renderer::new` returns an error listing the attempted families. Override
`font_families`/`fallback_families` when the host lacks these fonts (for example
macOS/Windows CJK or emoji families).

## Build, test, and sample

From the repository root:

```bash
cargo build --manifest-path crates/vt-render/Cargo.toml
cargo test --manifest-path crates/vt-render/Cargo.toml
cargo test --manifest-path crates/vt-render/Cargo.toml -- --ignored --nocapture
cargo run --manifest-path crates/vt-render/Cargo.toml --example render_sample -- /tmp/vt-render-sample.png
```

The sample writes a PNG containing ASCII, CJK wide characters, wide emoji,
indexed/256/true colors, inverse/faint/bold/italic/underline/strikethrough,
box-drawing borders, and a cursor. The rendered image depends on installed
system fonts; the default lists above are what the sample expects.

`--no-default-features` builds core rendering without the `image` dependency and
without the `encode` module:

```bash
cargo build --manifest-path crates/vt-render/Cargo.toml --no-default-features
```

The crate uses exact pinned versions matching the local cargo cache:
`fontdb 0.24.0`, `swash 0.2.7`, `tiny-skia 0.11.4`, `image 0.25.10`.

## Extracting to a standalone repository

The crate boundary is self-contained:

1. Move `crates/vt-render` to a new repository root (keep `Cargo.toml`,
   `LICENSE`, `README.md`, `src/`, `examples/`, `tests/` together).
2. Adjust package metadata in `Cargo.toml` if desired (name, version,
   repository, authors, license).
3. Remove the host repository's path dependency (if one was added) and depend on
   the new package by path, git, or registry.

No source changes are required. The crate source and manifest do not reference
asciinema-vim, avt, crossterm, serde_json, cast files, or external processes.

## License

MIT, see `LICENSE`.
