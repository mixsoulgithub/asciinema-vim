use std::env;
use std::process::ExitCode;

use vt_render::encode;
use vt_render::{
    Attrs, CellView, Color, Grid, RenderOptions, Rgb, Renderer, DEFAULT_FALLBACK_FAMILIES,
    DEFAULT_FONT_FAMILIES,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("render_sample: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let out = env::args().nth(1).unwrap_or_else(|| "vt-render-sample.png".to_string());
    let cols = 66usize;
    let rows = 18usize;
    let mut grid = Grid::new(cols, rows);

    let plain = Attrs::default();
    let bold = Attrs {
        bold: true,
        ..Attrs::default()
    };
    let underline = Attrs {
        underline: true,
        ..Attrs::default()
    };
    let faint = Attrs {
        faint: true,
        ..Attrs::default()
    };
    let italic = Attrs {
        italic: true,
        ..Attrs::default()
    };
    let strike = Attrs {
        strikethrough: true,
        ..Attrs::default()
    };
    let inverse = Attrs {
        inverse: true,
        ..Attrs::default()
    };

    put(&mut grid, 0, 1, "vt-render native sample", Some(Color::Indexed(10)), None, bold);
    put(&mut grid, 0, 26, "swash + fontdb + tiny-skia", None, None, underline);

    put(&mut grid, 1, 1, "ASCII: The quick brown fox jumps over 13 lazy dogs.", None, None, plain);

    let mut col = 1;
    col = put(&mut grid, 2, col, "Colors: ", None, None, plain);
    for (i, name) in ["red", "green", "yellow", "blue", "magenta", "cyan"].iter().enumerate() {
        col = put(
            &mut grid,
            2,
            col,
            &format!("{name} "),
            Some(Color::Indexed(1 + i as u8)),
            None,
            bold,
        );
    }
    put(&mut grid, 2, col, "truecolor", Some(Color::Rgb(255, 140, 40)), None, plain);

    let mut col = 1;
    col = put(&mut grid, 3, col, "Attrs: ", None, None, plain);
    col = put(&mut grid, 3, col, "bold ", None, None, bold);
    col = put(&mut grid, 3, col, "faint ", None, None, faint);
    col = put(&mut grid, 3, col, "italic ", None, None, italic);
    col = put(&mut grid, 3, col, "underline ", None, None, underline);
    col = put(&mut grid, 3, col, "strike ", None, None, strike);
    put(
        &mut grid,
        3,
        col,
        "inverse ",
        Some(Color::Rgb(20, 20, 20)),
        Some(Color::Rgb(240, 220, 120)),
        inverse,
    );

    let mut col = 1;
    col = put(&mut grid, 4, col, "Chinese: ", None, None, plain);
    put(&mut grid, 4, col, "中文宽字符测试", Some(Color::Indexed(3)), None, plain);

    let mut col = 1;
    col = put(&mut grid, 5, col, "Emoji: ", None, None, plain);
    put(&mut grid, 5, col, "🚀🔥😀", None, None, plain);

    let mut col = 1;
    col = put(&mut grid, 6, col, "Palette: ", None, None, plain);
    for index in 0..16u8 {
        let mut cell = CellView::default();
        cell.bg = Some(Color::Indexed(index));
        grid.set_cell(6, col, cell);
        col += 1;
    }
    col = put(&mut grid, 6, col, "  256: ", None, None, plain);
    for index in [21u8, 196, 226, 232, 255] {
        let mut cell = CellView::default();
        cell.bg = Some(Color::Indexed(index));
        grid.set_cell(6, col, cell);
        col += 1;
    }
    col = put(&mut grid, 6, col, " RGB: ", None, None, plain);
    for rgb in [
        Rgb::new(255, 0, 0),
        Rgb::new(0, 255, 0),
        Rgb::new(0, 0, 255),
    ] {
        let mut cell = CellView::default();
        cell.bg = Some(Color::Rgb(rgb.r, rgb.g, rgb.b));
        grid.set_cell(6, col, cell);
        col += 1;
    }

    // 盒线边框与分隔线。
    let box_color = Some(Color::Rgb(120, 200, 255));
    let top = "┌────────┬──────────────┐";
    let mid = "├────────┼──────────────┤";
    let bottom = "└────────┴──────────────┘";
    put(&mut grid, 8, 1, top, box_color, None, plain);
    put(&mut grid, 9, 1, "│ left   │ right        │", box_color, None, plain);
    put(&mut grid, 10, 1, mid, box_color, None, plain);
    put(&mut grid, 11, 1, "│ box    │ text         │", box_color, None, plain);
    put(&mut grid, 12, 1, bottom, box_color, None, plain);

    let mut col = 1;
    col = put(&mut grid, 14, col, "Cursor: ", None, None, plain);
    put(&mut grid, 14, col, "CURSOR", Some(Color::Rgb(240, 240, 240)), None, plain);
    grid.set_cursor(14, col + 2, true);

    put(
        &mut grid,
        16,
        1,
        "fonts: primary fallback lists documented in README",
        Some(Color::Indexed(8)),
        None,
        plain,
    );

    let options = RenderOptions {
        font_size_px: 16.0,
        line_height: 1.3,
        padding_px: 12.0,
        ..RenderOptions::default()
    };
    let mut renderer = Renderer::new(options)?;
    let frame = renderer.render(&grid)?;
    encode::save(&frame, &out)?;
    println!(
        "wrote {out} ({}x{}, glyph cache {}, primary={}, fallback={})",
        frame.width,
        frame.height,
        renderer.glyph_cache_len(),
        DEFAULT_FONT_FAMILIES[0],
        DEFAULT_FALLBACK_FAMILIES[0],
    );
    Ok(())
}

fn cell_width(ch: char) -> usize {
    let cp = ch as u32;
    if (0x1100..=0x115f).contains(&cp)
        || (0x2e80..=0xa4cf).contains(&cp)
        || (0xac00..=0xd7a3).contains(&cp)
        || (0xf900..=0xfaff).contains(&cp)
        || (0xfe30..=0xfe4f).contains(&cp)
        || (0xff00..=0xff60).contains(&cp)
        || (0xffe0..=0xffe6).contains(&cp)
        || (0x1f300..=0x1faff).contains(&cp)
        || (0x20000..=0x3fffd).contains(&cp)
    {
        2
    } else {
        1
    }
}

fn put(
    grid: &mut Grid,
    row: usize,
    mut col: usize,
    text: &str,
    fg: Option<Color>,
    bg: Option<Color>,
    attrs: Attrs,
) -> usize {
    for ch in text.chars() {
        let width = cell_width(ch);
        if width == 0 {
            continue;
        }
        if width == 2 {
            let mut head = CellView::wide_head(ch);
            head.fg = fg;
            head.bg = bg;
            head.attrs = attrs;
            grid.set_cell(row, col, head);
            let mut tail = CellView::wide_tail();
            tail.bg = bg;
            tail.attrs = attrs;
            grid.set_cell(row, col + 1, tail);
            col += 2;
        } else {
            let mut cell = CellView::new(ch);
            cell.fg = fg;
            cell.bg = bg;
            cell.attrs = attrs;
            grid.set_cell(row, col, cell);
            col += 1;
        }
    }
    col
}
