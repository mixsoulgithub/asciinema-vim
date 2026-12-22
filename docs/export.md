# Media export

In addition to the CLI `screenshot` and `video` subcommands, the editor supports interactive exports: Normal-mode `E` quick-exports the current frame as `<cast-stem>-<time>.png`, Visual-mode `E` quick-exports the selection as `<cast-stem>-<from>-<to>.mp4` next to the active tab's cast file, and `:export-frame [--crop <col,row,cols,rows>] <path>` / `:export-video [--speed <factor>] [--crop <col,row,cols,rows>] <path>` export to an explicit path and extension. They render directly from the active tab's in-memory `Cast` (including unsaved gap deletions and pasted segments), apply the active tab's crop rectangle when one is set unless an explicit `--crop` overrides that task (see "Crop" below), and use `:w`-independent atomic output via a same-directory temporary file and rename. Export runs in a background worker while the workspace enters read-only mode; `:export-cancel` requests cooperative cancellation. The CLI subcommands and editor commands share the same rendering/encoding core; the editor always builds an in-memory timeline index without touching disk timeline caches, and uses default render options (header theme/fonts/default 15 fps). Quick-export naming, range rules, and overwrite behavior are documented in [usage.md](usage.md#interactive-export).


`asciinema-vim` can render asciicast v3 recordings to images and videos without the interactive TUI. Rendering uses the native `crates/vt-render` crate (`fontdb`, `swash`, `tiny-skia`); screenshots and GIFs are produced entirely in Rust. Only MP4 and WebM need ffmpeg, and ffmpeg is used solely as an encoder receiving RGBA frames over stdin; it is never used to render terminal frames.

## Commands

```text
asciinema-vim screenshot <cast> --at <time> -o <out.png|jpg|jpeg|webp>
    [--crop <col,row,cols,rows>]
    [--theme <name>] [--font-size <px>] [--font-family <list>]
    [--line-height <n>] [--json]

asciinema-vim video <cast> -o <out.mp4|webm|gif>
    [--from <time>] [--to <time>] [--fps <n>] [--speed <factor>]
    [--crop <col,row,cols,rows>]
    [--theme <name>] [--font-size <px>] [--font-family <list>]
    [--line-height <n>] [--ffmpeg <path>] [--json]

asciinema-vim sheet <cast> -o <out.png|jpg|jpeg|webp>
    (--at <t>[,<t>...] | --every <dur>)
    [--from <time>] [--to <time>] [--cols <n>] [--no-label]
    [--crop <col,row,cols,rows>]
    [--theme <name>] [--font-size <px>] [--font-family <list>]
    [--line-height <n>] [--json]

asciinema-vim doctor [--json]
```

Examples:

```text
asciinema-vim screenshot demo.cast --at 11.123 -o frame.png
asciinema-vim video demo.cast --from 5 --to 15 -o clip.mp4
asciinema-vim video demo.cast --from 5 --to 15 -o clip.gif
asciinema-vim video demo.cast --from 5 --to 15 --speed 2 -o fast.mp4
asciinema-vim sheet demo.cast --every 1s --cols 4 -o sheet.png
asciinema-vim sheet demo.cast --at 0,1,2.5 --cols 2 --no-label -o sheet.webp
asciinema-vim screenshot demo.cast --at 11.123 --crop 10,3,60,20 -o region.png
asciinema-vim video demo.cast --from 5 --to 15 --speed 2 --crop 10,3,60,20 -o region.mp4
asciinema-vim sheet demo.cast --every 1s --crop 10,3,60,20 -o region-sheet.png
asciinema-vim doctor --json
```

The interactive entry point `asciinema-vim [flags] <file.cast>` is unchanged. A subcommand is recognized when the first argument is `screenshot`, `video`, `sheet`, `doctor`, `delete`, `cut`, or `inspect`/`dump`/`diff`/`check`.

## Times and range semantics

Time arguments use the same decimal and composite duration parser as the rest of the CLI: decimal seconds (`1.5`, `0.500s`) or `d`/`h`/`m`/`s`/`ms` composites (`1m`, `1h2m3.456s`). Zero is allowed for export times.

- `screenshot --at` defaults to `0` and is clamped to `[0, total_ms]`.
- `video --from` defaults to `0`; `--to` defaults to the recording total (`total_ms`). Both must satisfy `0 <= from < to <= total_ms`; invalid ranges are errors.
- `video --speed <factor>` re-samples the source timeline directly; output fps stays `--fps`, the source range `[from, to]` is unchanged, and no idle compression or ffmpeg `setpts`/external filter is used. `--speed` defaults to `1.0` and accepts any positive finite decimal; `0`, negative values, `NaN`, `inf`/`-inf`, non-numeric values, and missing values are errors.
- `--fps` defaults to `15` and accepts integers `1..=60`.
- For a range `[from, to]`, the number of frames is `N = max(1, ceil((to - from) * fps / (1000 * speed)))` (with `speed = 1.0` this is `ceil((to - from) * fps / 1000)`). Frame `k` (`0 <= k < N`) samples source time `t_k = from + floor(k * 1000 * speed / fps)` milliseconds, saturated and clamped to `to_ms`; sample times are monotonic non-decreasing and events with `t_ms <= t_k` are applied before rendering (`Frame(t)` semantics match the editor). With `speed > 1` skipped source times are not rendered; with `speed < 1` repeated source states reuse the static-frame cache while still emitting each sample. Output duration is `N / fps` seconds, normally within one output frame of `(to - from) / (1000 * speed)`.
- GIF frame delays still use cumulative rounding for `N / fps`; MP4/WebM rawvideo input remains `--fps`. A very large export that would exceed 10,000,000 frames is rejected with an error; use `--from`/`--to` to select a shorter range or increase `--speed`.
- `sheet --at` accepts decimal seconds (repeated and/or comma-separated) with the same parsing and clamping to `[0, total_ms]` as `dump --at`; tiles are emitted in the given order.
- `sheet --every <dur>` accepts composite durations (`d`/`h`/`m`/`s`/`ms` and decimal seconds). `--from` defaults to `0`, `--to` defaults to the recording total, and the range must satisfy `0 <= from < to <= total_ms`. Sample times are `from + k * every` for `k = 0, 1, ...` while `t <= to`; if `to` is not on a sample point, a final frame is taken at `to`.
- `--at` and `--every` are mutually exclusive and exactly one is required.
- `--from` and `--to` are only valid with `--every`; combining either with `--at` is an error.
- A sheet may contain at most 256 sampled frames; requesting more is an error suggesting a narrower range or a larger interval.

## Contact sheet layout

`sheet` renders a contact sheet: one composite PNG/JPG/WebP image containing multiple sampled frames (tiles) of the recording arranged in a grid, with a time label above each tile unless `--no-label` is given.

- `sheet` renders one tile per sampled time using the same `avt` replay and `vt-render` adapter as `screenshot`/`dump`. Each tile renders the complete screen cell grid at that time, with the cursor highlighted when visible, matching the screenshot cell styling.
- Every tile uses the Vt size of the first sampled time in the requested order as a fixed base canvas. Later resizes are cropped to the top-left when larger or padded with default blank cells when smaller, matching the video export policy.
- With `--crop <col,row,cols,rows>`, each tile extracts the closed cell rectangle `col..col+cols`, `row..row+rows` from its base canvas; cells outside the base canvas are filled with default blank cells. The crop does not change the base canvas size or tile layout coordinates, and the tile's rendered cell size becomes `crop.cols x crop.rows`. Labels are clipped to the cropped tile width, the 1-cell gaps and outer renderer padding stay unchanged, and the final image/JSON `width`/`height` reflect the cropped sheet. Cursor clamping/wide-tail fallback happens on the base canvas first; only a cursor inside the crop is mapped to tile-relative coordinates and highlighted, otherwise that tile hides the cursor.
- `--cols <n>` defaults to `4` and must be at least `1`. The effective column count is `min(n, count)`, so rows with fewer tiles than `--cols` do not leave empty trailing columns. Tiles are ordered left-to-right, top-to-bottom; the last row is left-aligned.
- Adjacent tiles are separated by exactly `1` cell column horizontally and `1` cell row vertically.
- By default each tile has one label row above it containing the sampled time formatted with the standard `format_duration` text, drawn with the same renderer, font, and theme. `--no-label` removes the label row. Labels longer than the tile width are clipped to the tile width.
- The reported and encoded image dimensions include the renderer's outer pixel padding, cell gaps, and label rows. `width` and `height` in the JSON summary always equal the actual encoded pixel dimensions.

## Output formats and atomic writes

`-o <path>` is required. The extension selects the format, case-insensitively:

- `screenshot`: `.png`, `.jpg`/`.jpeg` (JPEG quality 90), `.webp` (lossless WebP).
- `video`: `.gif` (pure Rust), `.mp4` (H.264 via ffmpeg), `.webm` (VP9/VP8 via ffmpeg).
- `sheet`: `.png`, `.jpg`/`.jpeg` (JPEG quality 90), `.webp` (lossless WebP); it never probes or invokes ffmpeg.

Unknown extensions are errors. Every output is written to a sibling temporary file and renamed into place only after encoding succeeds. On any failure the temporary file is removed and an existing target file is left untouched. The output directory must exist; parent directories are not created automatically.

## JSON summary and exit codes

With `--json`, stdout contains only one JSON object; without `--json`, stdout contains a one-line human summary. Errors go to stderr and the process exits non-zero. Successful commands exit `0`.

Screenshot summary fields:

```json
{"output":"frame.png","format":"png","width":784,"height":416,"at_ms":11123,"duration_ms":5000,"crop":null}
```

Video summary fields:

```json
{"output":"clip.mp4","format":"mp4","width":784,"height":416,"from_ms":5000,"to_ms":15000,"duration_ms":10000,"fps":15,"speed":1.0,"frames":150,"output_duration_ms":10000,"ffmpeg_version":"8.0.1","crop":null}
```

`from_ms`/`to_ms`/`duration_ms` describe the source time range (`duration_ms = to_ms - from_ms`) and are not scaled by `--speed`; `speed` is the export factor (`1.0` by default) and is always present. `frames / fps` is the actual output duration, and `output_duration_ms` is `frames * 1000 / fps` rounded to the nearest millisecond. `ffmpeg_version` is the parsed version string for MP4/WebM and `null` for GIF. The human-readable summary also reports speed and output duration. Format names are canonical `png`, `jpg`, `webp`, `gif`, `mp4`, `webm` (a `.jpeg` path reports `jpg`).

Sheet summary fields:

```json
{"output":"sheet.png","format":"png","width":1234,"height":800,"cols":4,"count":8,"times_ms":[0,500,1000,1500,2000,2500,3000,3500],"crop":null}
```

`times_ms` lists the effective (clamped) sample times in tile order, `count` is `times_ms.len()`, `cols` is the effective column count (`min(requested --cols, count)`), and `width`/`height` match the encoded image pixels.

All three export summaries include a top-level `crop` field: `null` when `--crop` was not given, otherwise `{"col":<n>,"row":<n>,"cols":<n>,"rows":<n>}`. `--crop` accepts exactly four comma-separated non-negative decimal integers (`col,row,cols,rows`, no whitespace) with `cols >= 1` and `rows >= 1`; invalid values, duplicate `--crop`, and missing values are errors before any output is written. `width`/`height` always reflect the actual cropped output dimensions.

## Themes

Theme resolution order:

1. `--theme <name>` selects an application built-in theme: `default`, `asciinema`, or `github-dark`. An unknown name is an error listing the available names.
2. Otherwise, if the cast header has `term.theme` with `fg`, `bg`, and/or `palette`, those values are used. Colors are `#rrggbb`; `palette` is a colon-separated list of 8 or 16 `#rrggbb` colors. With 8 colors, entries 8-15 are copied from entries 0-7.
3. Missing fields use the built-in default theme values. If a present field is malformed (invalid hex, wrong palette length, non-string), the entire header theme falls back to the built-in default theme; malformed header themes never fail an export.
4. With no `--theme` and no usable header theme, the built-in default theme is used.

Theme values are passed to `vt-render` as `vt_render::Theme`; built-in theme name mapping stays in the application layer.

## Fonts and rendering options

- `--font-size <px>` overrides `RenderOptions::font_size_px` (default `16`).
- `--line-height <n>` overrides `RenderOptions::line_height` (default `1.25`).
- `--font-family <list>` is a comma-separated primary font family priority list and replaces the default primary list while keeping the default fallback list.
- Default primary and fallback family lists come from `vt_render::DEFAULT_FONT_FAMILIES` and `vt_render::DEFAULT_FALLBACK_FAMILIES`, documented in `crates/vt-render/README.md`. Fonts are discovered from system fonts; nothing is downloaded. If no primary family resolves, the command fails with an error naming the attempted families.
- The recording cursor is drawn whenever the avt cursor is visible at the rendered frame; there is no separate CLI toggle.

The app-layer adapter (`src/media/avt_adapter.rs`) maps the visible `avt::Vt` screen (cells, wide heads/tails, indexed/true colors, bold/faint/italic/underline/blink/inverse/strikethrough, cursor) to `vt_render::Screen`. Cursor columns at `cols` and out-of-range positions are clamped to the grid; hidden cursors are not drawn.

## Canvas and resize policy

- `screenshot` renders the Vt size at the target time.
- `video` fixes the canvas to the Vt size of the frame at `from`. If a later resize makes the Vt larger, frames are cropped to the top-left of the fixed canvas; if smaller, the remaining area is filled with default blank cells. Output width and height therefore stay constant for the whole video, which ffmpeg requires. Use separate exports around a resize if the new size should be exported at full size. MP4 and WebM use `yuv420p`, which requires even width and height; when the rendered size is odd, one pixel of terminal background color is padded on the right and/or bottom and the reported output dimensions match the encoded video. GIF keeps the rendered size unchanged.

## Crop

CLI `screenshot`, `video`, and `sheet` accept `--crop <col,row,cols,rows>` and share the exact closed-cell crop semantics with TUI exports. TUI exports (`E` in Normal or Visual mode, `:export-frame`, `:export-video`) use the active tab's crop rectangle by default and only export that closed cell rectangle; `:export-frame --crop <rect>` and `:export-video --crop <rect>` override the rectangle for that task only without changing the tab's active crop. In both CLI and TUI, changing or clearing the active crop while an export is running does not affect the running task; a new task snapshots the then-current crop. Explicit CLI `--crop` and TUI export `--crop` are parsed by the same strict `col,row,cols,rows` parser, accept options and paths in any order, and fail before output creation/read-only mode on invalid input. The widget/overlay box characters and Crop-mode spatial cursor are UI-only and never appear in exported pixels.

For `screenshot` and `video`, the crop rectangle is applied after rendering: the rendered canvas expands when the crop extends past the Vt, then the closed cell rectangle is cropped to exact pixels (outer renderer padding excluded). For `video`, the rectangle is identical for every frame and combines with `--speed`/`--from`/`--to`/`--fps`/`--ffmpeg`; GIF dimensions are the cropped pixel size and MP4/WebM apply their existing even-dimension padding. For `sheet`, each tile uses the cropped cell rectangle from its fixed base canvas as described under "Contact sheet layout".

Interactive video exports snapshot speed at task start as well, just like crop. Visual `E` and `:export-video` without `--speed` use the playback speed at launch; `:export-video --speed <factor>` overrides it explicitly, and `--speed`/`--crop`/path order is arbitrary. Changing playback speed while a task runs affects only future exports. Normal `E` and `:export-frame` never apply speed. Crop and speed combine independently: source sample times are computed first from speed, then each rendered frame is cropped to the active/override rectangle; output dimensions remain the crop pixel size and frame count/timing follow speed.

Crop coordinates are 0-based cast terminal cells and include the four boundary cells' complete pixels. Using the renderer's actual cell size and padding, the pixel rectangle is computed with rounding:

- `left = round(padding_px + col * cell_w)`
- `top = round(padding_px + row * cell_h)`
- `right = round(padding_px + (col + cols) * cell_w)`
- `bottom = round(padding_px + (row + rows) * cell_h)`

with saturating/clamping to the rendered frame and requiring non-empty width and height. The outer `padding_px` is excluded; output width is `right - left` and height is `bottom - top`. Wide characters are hard-cropped on cell column boundaries, and the recording cursor renders normally when inside the region and is cropped out otherwise.

If the crop's `right`/`bottom` exceeds the export frame's current Vt size (for example after a cast resize or a crop set at another time), the render canvas expands to `max(base_cols, crop.right)` by `max(base_rows, crop.bottom)` with extra cells padded as theme background blank cells, so the cropped output dims stay constant at the crop pixel size. For video, the base canvas is still chosen at `from_ms` as before and then expanded by the crop; every frame is rendered on that same canvas and cropped before encoding. GIF uses the exact cropped pixel dimensions (subject to the 65535 limit); MP4/WebM use the cropped pixel dimensions for `-s` input, then apply the existing even-dimension padding rule and report `even_dimensions(cropped_size)`. Cancellation, atomic writes, temporary-file cleanup, progress, and read-only rules are unchanged.

## GIF encoding

GIF export is pure Rust and never probes or invokes ffmpeg. It uses the `gif` crate (`0.14.2`) with `color_quant` NeuQuant palette quantization through `gif::Frame::from_rgba_speed` at speed `10`, with a local palette per frame. Frames are opaque and loop forever (`Repeat::Infinite`). GIF spacing is in 10 ms units; per-frame delays are computed by rounding the cumulative timeline so the summed delay stays within one centisecond of `N * 1000 / fps` ms. GIF dimensions must fit `u16` (max 65535x65535). Because GIF is paletted, colors are approximated; PNG and lossless WebP preserve exact RGBA.

Static frames are reused: when no events apply between two sample times, the previously rendered RGBA frame is emitted again at each sample; the frame count and timing are unchanged.

## MP4/WebM and ffmpeg

Only `.mp4` and `.webm` probe or invoke ffmpeg.

Path resolution order:

1. `--ffmpeg <path>`
2. `$ASCIINEMA_VIM_FFMPEG`
3. `ffmpeg` found on `PATH`

An explicit path or environment path that is missing/non-executable is an error. If none is found the error notes that all three sources were checked.

Version probing runs `ffmpeg -hide_banner -version` and parses the first line. Tokens such as `8.0.1-3ubuntu2` parse as `8.0.1`; unparseable tokens such as `N-...` keep their raw string and are treated as unsupported. Minimum version is `4.0`.

Capability probing runs `ffmpeg -hide_banner -encoders` and `ffmpeg -hide_banner -formats`:

- MP4 requires encoder `libx264` and muxer `mp4`.
- WebM requires encoder `libvpx-vp9` or `libvpx`, and muxer `webm`. When both encoders exist, `libvpx-vp9` is preferred.

Probe failures report the probed path, version, and missing items. Probing is lazy: interactive playback never probes ffmpeg, and a media command probes only when it needs MP4/WebM.

The encoder command is invoked without a shell:

```text
ffmpeg -hide_banner -loglevel error -y
  -f rawvideo -pix_fmt rgba -s WxH -r <fps> -i -
  <codec args> -f <mp4|webm> <temporary-output>
```

MP4 uses `-c:v libx264 -pix_fmt yuv420p -movflags +faststart`; WebM uses VP9 (`-c:v libvpx-vp9 -pix_fmt yuv420p -b:v 0 -crf 30`) when available, otherwise VP8 (`-c:v libvpx -pix_fmt yuv420p -b:v 2M`). Frames are written as raw RGBA to stdin and stdin is closed when finished. stderr is captured in a reader thread and truncated in error messages. On write/render failure the child is killed and reaped, temporary output is deleted, and any existing target remains intact; success atomically renames the temporary file.

## Doctor

`doctor` reports native renderer availability (default fonts resolvable) and ffmpeg path/source/version/encoder/muxer capabilities. It exits `0` even when the renderer is unavailable or ffmpeg is missing, so it can be used to diagnose an environment.

`doctor --json` output shape:

```json
{
  "renderer": {
    "available": true,
    "error": null,
    "font_families": ["..."],
    "fallback_families": ["..."]
  },
  "ffmpeg": {
    "available": true,
    "error": null,
    "path": "/usr/bin/ffmpeg",
    "source": "path",
    "version": "8.0.1-3ubuntu2",
    "version_parsed": "8.0.1",
    "version_ok": true,
    "minimum_version": "4.0",
    "encoders": {"libx264": true, "libvpx_vp9": true, "libvpx": true},
    "formats": {"mp4": true, "webm": true},
    "mp4": {"supported": true, "missing": []},
    "webm": {"supported": true, "missing": []},
    "notes": []
  }
}
```

Without ffmpeg, `ffmpeg.available` is `false`, `error` explains why, and capability fields are false/empty.

## Performance and limits

- Rendering and encoding are synchronous and CPU-bound. Renderer fonts and glyph caches are built once per export; static frames are reused when no events apply.
- For long recordings, export a range with `--from`/`--to`; the output duration is `frames / fps` and all sampled frames are written even when the screen is static.
- Screenshot and GIF are native Rust only and do not depend on ffmpeg or any other external terminal renderer/encoder. MP4/WebM must have a working ffmpeg; missing ffmpeg does not affect screenshot or GIF.
- `crates/vt-render` stays application-agnostic. The root application depends on it as a path package (`vt-render = { path = "crates/vt-render" }`); moving `crates/vt-render` to a standalone repository requires changing only the package metadata and this path dependency, not renderer code.
