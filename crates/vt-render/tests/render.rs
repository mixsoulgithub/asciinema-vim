use std::time::Instant;

use vt_render::{
    Attrs, CellView, Color, CursorView, Grid, RenderOptions, RgbaFrame, Rgb, Screen, Theme,
    Renderer,
};

fn test_options() -> RenderOptions {
    RenderOptions {
        font_size_px: 16.0,
        line_height: 1.25,
        padding_px: 4.0,
        draw_cursor: false,
        supersample: 1,
        ..RenderOptions::default()
    }
}

fn custom_theme() -> Theme {
    Theme {
        fg: Rgb::new(220, 220, 220),
        bg: Rgb::new(10, 20, 30),
        palette: std::array::from_fn(|i| Rgb::new((i as u8) * 16, 0, 0)),
    }
}

fn cell_center(renderer: &Renderer, options: &RenderOptions, row: usize, col: usize) -> (u32, u32) {
    let (cw, ch) = renderer.cell_size();
    let x = (options.padding_px + (col as f32 + 0.5) * cw).floor() as u32;
    let y = (options.padding_px + (row as f32 + 0.5) * ch).floor() as u32;
    (x, y)
}

fn cell_bounds(
    renderer: &Renderer,
    options: &RenderOptions,
    frame: &RgbaFrame,
    row: usize,
    col: usize,
    span: usize,
) -> (u32, u32, u32, u32) {
    let (cw, ch) = renderer.cell_size();
    let x0 = (options.padding_px + col as f32 * cw).floor().max(0.0) as u32;
    let x1 = ((options.padding_px + (col + span) as f32 * cw).ceil() as u32).min(frame.width);
    let y0 = (options.padding_px + row as f32 * ch).floor().max(0.0) as u32;
    let y1 = ((options.padding_px + (row + 1) as f32 * ch).ceil() as u32).min(frame.height);
    (x0, y0, x1, y1)
}

fn region_pixels(
    frame: &RgbaFrame,
    bounds: (u32, u32, u32, u32),
) -> Vec<u8> {
    let (x0, y0, x1, y1) = bounds;
    let mut out = Vec::new();
    for y in y0..y1 {
        for x in x0..x1 {
            if let Some(px) = frame.pixel(x, y) {
                out.extend_from_slice(&px);
            }
        }
    }
    out
}

#[test]
fn dimensions_and_background() {
    let mut options = test_options();
    options.theme = custom_theme();
    options.padding_px = 5.0;
    let mut renderer = Renderer::new(options.clone()).unwrap();

    let empty = Grid::new(0, 0);
    let frame = renderer.render(&empty).unwrap();
    assert_eq!(frame.width, 10);
    assert_eq!(frame.height, 10);
    assert_eq!(frame.pixels.len(), 10 * 10 * 4);
    assert!(frame.pixels.chunks_exact(4).all(|p| p[3] == 255));
    assert_eq!(frame.pixel(5, 5), Some([10, 20, 30, 255]));

    let grid = Grid::new(5, 3);
    let frame = renderer.render(&grid).unwrap();
    let (cw, ch) = renderer.cell_size();
    let expected_w = (5.0 * cw + 2.0 * 5.0).round() as u32;
    let expected_h = (3.0 * ch + 2.0 * 5.0).round() as u32;
    assert_eq!((frame.width, frame.height), (expected_w, expected_h));
    assert_eq!(renderer.frame_size(5, 3), (expected_w, expected_h));
    assert_eq!(frame.pixels.len(), (expected_w * expected_h * 4) as usize);
    assert_eq!(frame.pixel(0, 0), Some([10, 20, 30, 255]));

    let mut padded_zero = test_options();
    padded_zero.padding_px = 0.0;
    padded_zero.theme = custom_theme();
    let mut renderer0 = Renderer::new(padded_zero).unwrap();
    let frame0 = renderer0.render(&Grid::new(0, 0)).unwrap();
    assert_eq!((frame0.width, frame0.height), (0, 0));
    assert!(frame0.pixels.is_empty());

    let mut ss2 = options.clone();
    ss2.supersample = 2;
    let mut renderer2 = Renderer::new(ss2).unwrap();
    let frame2 = renderer2.render(&grid).unwrap();
    assert_eq!((frame2.width, frame2.height), (expected_w, expected_h));
    assert_eq!(frame2.pixels.len(), (expected_w * expected_h * 4) as usize);
    assert_eq!(frame2.pixel(0, 0), Some([10, 20, 30, 255]));

    let mut one_space = Grid::new(1, 1);
    one_space.set_cell(0, 0, CellView::default());
    let f1 = renderer.render(&one_space).unwrap();
    let f2 = renderer2.render(&one_space).unwrap();
    assert_eq!((f1.width, f1.height), (f2.width, f2.height));
    assert_eq!(f1.pixel(5, 5), Some([10, 20, 30, 255]));
    assert_eq!(f2.pixel(5, 5), Some([10, 20, 30, 255]));
}

#[test]
fn colors_and_attributes() {
    let mut options = test_options();
    options.theme = custom_theme();
    let theme = options.theme.clone();
    let mut renderer = Renderer::new(options.clone()).unwrap();
    let mut grid = Grid::new(16, 6);

    for i in 0..16usize {
        let mut cell = CellView::default();
        cell.bg = Some(Color::Indexed(i as u8));
        grid.set_cell(0, i, cell);
    }
    let extras = [
        Color::Indexed(16),
        Color::Indexed(196),
        Color::Indexed(231),
        Color::Indexed(232),
        Color::Indexed(255),
        Color::Rgb(1, 2, 3),
    ];
    for (i, color) in extras.iter().enumerate() {
        let mut cell = CellView::default();
        cell.bg = Some(*color);
        grid.set_cell(1, i, cell);
    }

    let mut inv = CellView::default();
    inv.fg = Some(Color::Rgb(1, 2, 3));
    inv.bg = Some(Color::Rgb(4, 5, 6));
    inv.attrs.inverse = true;
    grid.set_cell(2, 0, inv);

    let mut underline = CellView::default();
    underline.attrs.underline = true;
    grid.set_cell(2, 1, underline);

    let mut faint = CellView::default();
    faint.fg = Some(Color::Rgb(255, 0, 0));
    faint.bg = Some(Color::Rgb(0, 0, 0));
    faint.attrs.faint = true;
    faint.attrs.underline = true;
    grid.set_cell(2, 2, faint);

    let mut strike = CellView::default();
    strike.fg = Some(Color::Rgb(0, 255, 0));
    strike.attrs.strikethrough = true;
    grid.set_cell(2, 3, strike);

    let mut colored = CellView::new('M');
    colored.fg = Some(Color::Rgb(255, 0, 255));
    grid.set_cell(3, 0, colored);

    let frame = renderer.render(&grid).unwrap();

    for i in 0..16usize {
        let (x, y) = cell_center(&renderer, &options, 0, i);
        let px = frame.pixel(x, y).unwrap();
        let expected = theme.palette[i];
        assert_eq!(
            [px[0], px[1], px[2]],
            [expected.r, expected.g, expected.b],
            "palette index {i}"
        );
    }

    let expected_extras = [
        [0u8, 0, 0],
        [255, 0, 0],
        [255, 255, 255],
        [8, 8, 8],
        [238, 238, 238],
        [1, 2, 3],
    ];
    for (i, expected) in expected_extras.iter().enumerate() {
        let (x, y) = cell_center(&renderer, &options, 1, i);
        let px = frame.pixel(x, y).unwrap();
        assert_eq!(&px[..3], expected, "extra color cell {i}");
    }

    let (x, y) = cell_center(&renderer, &options, 2, 0);
    assert_eq!(frame.pixel(x, y).unwrap()[..3], [1, 2, 3]);

    let bounds = cell_bounds(&renderer, &options, &frame, 2, 1, 1);
    let px = region_pixels(&frame, bounds);
    let theme_fg = [theme.fg.r, theme.fg.g, theme.fg.b];
    let mut found_fg = false;
    for chunk in px.chunks_exact(4) {
        if chunk[..3] == theme_fg {
            found_fg = true;
            break;
        }
    }
    assert!(found_fg, "default fg underline should use theme foreground");

    let bounds = cell_bounds(&renderer, &options, &frame, 2, 2, 1);
    let px = region_pixels(&frame, bounds);
    let mut faint_red = false;
    let mut pure_red = false;
    for chunk in px.chunks_exact(4) {
        let [r, g, b, _] = [chunk[0], chunk[1], chunk[2], chunk[3]];
        if r == 255 && g == 0 && b == 0 {
            pure_red = true;
        }
        if (60..=180).contains(&r) && g == 0 && b == 0 {
            faint_red = true;
        }
    }
    assert!(faint_red, "faint underline should be mixed toward background");
    assert!(!pure_red, "faint foreground should not match full foreground");

    let bounds = cell_bounds(&renderer, &options, &frame, 2, 3, 1);
    let px = region_pixels(&frame, bounds);
    assert!(px
        .chunks_exact(4)
        .any(|chunk| chunk[0] == 0 && chunk[1] == 255 && chunk[2] == 0));

    let bounds = cell_bounds(&renderer, &options, &frame, 3, 0, 1);
    let px = region_pixels(&frame, bounds);
    assert!(px.chunks_exact(4).any(|chunk| chunk[0] > 150
        && chunk[1] < 80
        && chunk[2] > 150));

    let render_attr = |renderer: &mut Renderer, attrs: Attrs| -> RgbaFrame {
        let mut g = Grid::new(2, 1);
        let mut cell = CellView::new('M');
        cell.fg = Some(Color::Rgb(230, 230, 230));
        cell.attrs = attrs;
        g.set_cell(0, 0, cell);
        renderer.render(&g).unwrap()
    };
    let normal_frame = render_attr(&mut renderer, Attrs::default());
    let bold_frame = render_attr(
        &mut renderer,
        Attrs {
            bold: true,
            ..Attrs::default()
        },
    );
    let italic_frame = render_attr(
        &mut renderer,
        Attrs {
            italic: true,
            ..Attrs::default()
        },
    );
    let blink_frame = render_attr(
        &mut renderer,
        Attrs {
            blink: true,
            ..Attrs::default()
        },
    );
    let ink = |frame: &RgbaFrame| {
        frame
            .pixels
            .chunks_exact(4)
            .filter(|c| c[..3] != [10, 20, 30])
            .count()
    };
    assert!(ink(&normal_frame) > 0);
    assert!(ink(&bold_frame) > 0);
    assert!(ink(&italic_frame) > 0);
    assert_ne!(
        normal_frame.pixels, bold_frame.pixels,
        "bold should alter glyph rendering"
    );
    assert_ne!(
        normal_frame.pixels, italic_frame.pixels,
        "italic should alter glyph rendering"
    );
    assert_eq!(
        normal_frame.pixels, blink_frame.pixels,
        "blink renders statically as normal"
    );
}

#[test]
fn wide_chars_emoji_and_boxes() {
    let mut options = test_options();
    options.theme = custom_theme();
    let theme = options.theme.clone();
    let mut renderer = Renderer::new(options.clone()).unwrap();

    let mut grid = Grid::new(10, 5);
    let mut head = CellView::wide_head('中');
    head.fg = Some(Color::Rgb(255, 255, 0));
    head.bg = Some(Color::Rgb(0, 0, 255));
    grid.set_cell(0, 0, head);
    let mut tail = CellView::wide_tail();
    tail.bg = Some(Color::Rgb(255, 0, 0));
    grid.set_cell(0, 1, tail);
    let mut next = CellView::new('A');
    next.fg = Some(Color::Rgb(0, 255, 0));
    grid.set_cell(0, 2, next);

    let mut emoji_head = CellView::wide_head('🚀');
    emoji_head.fg = Some(Color::Rgb(255, 0, 0));
    grid.set_cell(1, 0, emoji_head);
    grid.set_cell(1, 1, CellView::wide_tail());

    // 最后一列为宽字符头, 超出网格部分应被裁掉而不 panic。
    let edge = CellView::wide_head('中');
    grid.set_cell(2, 9, edge);
    // 孤立 width 0 尾格。
    grid.set_cell(3, 0, CellView::wide_tail());

    let red = "─";
    for col in 0..4usize {
        let mut cell = CellView::new(red.chars().next().unwrap());
        cell.fg = Some(Color::Rgb(255, 0, 0));
        grid.set_cell(4, col, cell);
    }

    let frame = renderer.render(&grid).unwrap();

    let bounds = cell_bounds(&renderer, &options, &frame, 0, 1, 1);
    let tail_px = region_pixels(&frame, bounds);
    let has_blue_bg = tail_px
        .chunks_exact(4)
        .any(|c| c[0] == 0 && c[1] == 0 && c[2] == 255);
    let has_tail_red_bg = tail_px
        .chunks_exact(4)
        .any(|c| c[0] > 200 && c[1] < 60 && c[2] < 60);
    assert!(has_blue_bg, "wide tail inherits head background");
    assert!(!has_tail_red_bg, "wide tail cell background is skipped");

    let bounds = cell_bounds(&renderer, &options, &frame, 0, 0, 2);
    let px = region_pixels(&frame, bounds);
    assert!(
        px.chunks_exact(4).any(|c| c[0] > 150 && c[1] > 150 && c[2] < 80),
        "CJK wide char should have foreground ink"
    );

    let bounds = cell_bounds(&renderer, &options, &frame, 0, 2, 1);
    let px = region_pixels(&frame, bounds);
    assert!(px.chunks_exact(4).any(|c| c[1] > 150 && c[0] < 100));

    let bounds = cell_bounds(&renderer, &options, &frame, 1, 0, 2);
    let px = region_pixels(&frame, bounds);
    assert!(
        px.chunks_exact(4).any(|c| c[..3] != [theme.bg.r, theme.bg.g, theme.bg.b]),
        "emoji should render via fallback"
    );

    let bounds = cell_bounds(&renderer, &options, &frame, 4, 0, 4);
    let px = region_pixels(&frame, bounds);
    let red_ink = px
        .chunks_exact(4)
        .filter(|c| c[0] > 150 && c[1] < 100 && c[2] < 100)
        .count();
    assert!(red_ink > 20, "box line should draw with tiny-skia");
    let boundary_x = (options.padding_px + 1.0 * renderer.cell_size().0).floor() as u32;
    let (_, y0, _, y1) = bounds;
    let mut joined = false;
    for x in boundary_x.saturating_sub(1)..=boundary_x + 1 {
        for y in y0..y1 {
            if let Some(px) = frame.pixel(x, y) {
                if px[0] > 120 && px[1] < 120 && px[2] < 120 {
                    joined = true;
                    break;
                }
            }
        }
        if joined {
            break;
        }
    }
    assert!(joined, "adjacent horizontal box segments should connect across cells");
}

#[test]
fn cursor_and_resize() {
    let mut options = test_options();
    options.theme = custom_theme();
    options.draw_cursor = true;
    let mut renderer = Renderer::new(options.clone()).unwrap();
    let theme = options.theme.clone();

    let mut grid = Grid::new(4, 2);
    let hidden = renderer.render(&grid).unwrap();

    grid.set_cursor(1, 2, true);
    let shown = renderer.render(&grid).unwrap();
    let (x, y) = cell_center(&renderer, &options, 1, 2);
    assert_eq!(
        shown.pixel(x, y).unwrap()[..3],
        [theme.fg.r, theme.fg.g, theme.fg.b]
    );
    assert_ne!(hidden.pixels, shown.pixels);

    grid.set_cursor(usize::MAX, usize::MAX, true);
    let clamped = renderer.render(&grid).unwrap();
    let (x, y) = cell_center(&renderer, &options, 1, 3);
    assert_eq!(
        clamped.pixel(x, y).unwrap()[..3],
        [theme.fg.r, theme.fg.g, theme.fg.b]
    );

    // 光标在宽字符尾格时延伸到宽字符头。
    let mut wide = Grid::new(4, 2);
    let mut head = CellView::wide_head(' ');
    head.width = 2;
    wide.set_cell(0, 0, head);
    wide.set_cell(0, 1, CellView::wide_tail());
    wide.set_cursor(0, 1, true);
    let wide_frame = renderer.render(&wide).unwrap();
    for col in 0..2usize {
        let (x, y) = cell_center(&renderer, &options, 0, col);
        assert_eq!(
            wide_frame.pixel(x, y).unwrap()[..3],
            [theme.fg.r, theme.fg.g, theme.fg.b]
        );
    }

    let mut no_cursor_options = options.clone();
    no_cursor_options.draw_cursor = false;
    let mut no_cursor = Renderer::new(no_cursor_options).unwrap();
    let grid_nc = {
        let mut g = Grid::new(4, 2);
        g.set_cursor(1, 2, true);
        g
    };
    let with_off = no_cursor.render(&grid_nc).unwrap();
    let hidden_grid = Grid::new(4, 2);
    assert_eq!(with_off.pixels, no_cursor.render(&hidden_grid).unwrap().pixels);

    // 复用同一 Renderer 和输出 buffer 处理 resize。
    let mut frame = RgbaFrame::new(3, 3);
    for (cols, rows) in [(4usize, 2usize), (6, 3), (2, 1)] {
        let g = Grid::new(cols, rows);
        renderer.render_into(&g, &mut frame).unwrap();
        let expected = renderer.frame_size(cols, rows);
        assert_eq!((frame.width, frame.height), expected);
        assert_eq!(frame.pixels.len(), (expected.0 * expected.1 * 4) as usize);
        assert_eq!(frame.pixel(0, 0), Some([10, 20, 30, 255]));
    }
}

#[test]
fn determinism_and_reuse() {
    let mut options = test_options();
    options.theme = custom_theme();
    let mut grid = Grid::new(20, 6);
    for row in 0..6usize {
        for col in 0..20usize {
            let mut cell = CellView::new(if (row + col) % 3 == 0 { 'g' } else { 'A' });
            cell.fg = Some(Color::Indexed((row * 20 + col) as u8 % 16));
            cell.attrs.bold = (row + col) % 5 == 0;
            cell.attrs.underline = row == 2;
            grid.set_cell(row, col, cell);
        }
    }
    let mut renderer = Renderer::new(options.clone()).unwrap();
    let first = renderer.render(&grid).unwrap();
    let cache_after_first = renderer.glyph_cache_len();
    let second = renderer.render(&grid).unwrap();
    assert_eq!(first, second);
    assert_eq!(cache_after_first, renderer.glyph_cache_len());

    let mut renderer2 = Renderer::new(options).unwrap();
    let fresh = renderer2.render(&grid).unwrap();
    assert_eq!(first.pixels, fresh.pixels);
    assert_eq!((first.width, first.height), (fresh.width, fresh.height));

    let mut reused = RgbaFrame {
        width: 1,
        height: 1,
        pixels: vec![7; 4096],
    };
    renderer.render_into(&grid, &mut reused).unwrap();
    assert_eq!(reused, first);
}

#[test]
fn errors_and_edge_cases() {
    let mut options = test_options();
    options.font_families = vec!["DefinitelyMissingFontFamilyXYZ".to_string()];
    let err = match Renderer::new(options) {
        Ok(_) => panic!("missing font family should fail"),
        Err(err) => err,
    };
    assert!(err.contains("DefinitelyMissingFontFamilyXYZ"), "{err}");

    let mut bad = test_options();
    bad.font_size_px = 0.0;
    assert!(Renderer::new(bad).is_err());

    let mut bad = test_options();
    bad.line_height = -1.0;
    assert!(Renderer::new(bad).is_err());

    let mut bad = test_options();
    bad.padding_px = -2.0;
    assert!(Renderer::new(bad).is_err());

    let mut bad = test_options();
    bad.supersample = 0;
    assert!(Renderer::new(bad).is_err());

    let mut renderer = Renderer::new(test_options()).unwrap();
    let mut grid = Grid::new(4, 2);
    let missing = CellView::new('\u{10FFFD}');
    grid.set_cell(0, 0, missing);
    grid.set_cell(0, 1, CellView::new('\u{0301}'));
    let mut inverse_cursor = Grid::new(4, 2);
    inverse_cursor.set_cursor(0, 0, true);
    assert!(renderer.render(&grid).is_ok());
    assert!(renderer.render(&inverse_cursor).is_ok());
}

#[test]
fn custom_screen_impl_is_used() {
    struct Tiny;
    impl Screen for Tiny {
        fn cols(&self) -> usize {
            2
        }
        fn rows(&self) -> usize {
            1
        }
        fn cell(&self, row: usize, col: usize) -> CellView {
            if row == 0 && col == 0 {
                CellView::new('X')
            } else {
                CellView::default()
            }
        }
        fn cursor(&self) -> CursorView {
            CursorView {
                row: 0,
                col: 1,
                visible: false,
            }
        }
    }
    let options = test_options();
    let mut renderer = Renderer::new(options).unwrap();
    let frame = renderer.render(&Tiny).unwrap();
    assert_eq!(
        (frame.width, frame.height),
        renderer.frame_size(2, 1)
    );
}

#[test]
#[ignore]
fn perf_80x24_prints_timing() {
    let mut options = test_options();
    options.theme = custom_theme();
    let mut grid = Grid::new(80, 24);
    for row in 0..24usize {
        for col in 0..80usize {
            let ch = match (row + col) % 10 {
                0 => 'A',
                1 => 'b',
                2 => '3',
                3 => ' ',
                4 => '#',
                _ => 'x',
            };
            let mut cell = CellView::new(ch);
            cell.fg = Some(Color::Indexed((row + col) as u8 % 16));
            cell.attrs.underline = row == 2;
            grid.set_cell(row, col, cell);
        }
    }
    let mut renderer = Renderer::new(options).unwrap();
    let _ = renderer.render(&grid).unwrap();
    let frames = 20;
    let start = Instant::now();
    for _ in 0..frames {
        let _ = renderer.render(&grid).unwrap();
    }
    let elapsed = start.elapsed();
    println!(
        "80x24 frames={} total={:?} per_frame={:?} glyph_cache={}",
        frames,
        elapsed,
        elapsed / frames,
        renderer.glyph_cache_len()
    );
}

#[cfg(feature = "encode")]
#[test]
fn encode_helpers() {
    use vt_render::encode;

    let mut options = test_options();
    options.theme = custom_theme();
    let mut renderer = Renderer::new(options).unwrap();
    let mut grid = Grid::new(2, 1);
    grid.set_cell(0, 0, CellView::new('A'));
    let frame = renderer.render(&grid).unwrap();

    let png = encode::encode_png(&frame).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let jpeg = encode::encode_jpeg(&frame, 80).unwrap();
    assert_eq!(&jpeg[..2], &[0xff, 0xd8]);
    let webp = encode::encode_webp(&frame).unwrap();
    assert_eq!(&webp[..4], b"RIFF");
    assert_eq!(&webp[8..12], b"WEBP");

    assert_eq!(encode::EncodeFormat::from_extension("PNG"), Some(encode::EncodeFormat::Png));
    assert_eq!(encode::EncodeFormat::from_extension("jpg"), Some(encode::EncodeFormat::Jpeg));
    assert_eq!(encode::EncodeFormat::from_extension("webp"), Some(encode::EncodeFormat::Webp));
    assert_eq!(encode::EncodeFormat::from_extension("gif"), None);

    let empty = RgbaFrame {
        width: 0,
        height: 0,
        pixels: Vec::new(),
    };
    assert!(encode::encode_png(&empty).is_err());
}
