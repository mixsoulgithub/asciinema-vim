use avt::{Color as AvtColor, Pen, Vt};
use serde_json::Value;
use vt_render::{Attrs, CellView, Color, CursorView, Rgb, Screen, Theme};

use crate::cast::Header;

/// 把当前 avt::Vt 可见屏映射到 vt_render::Screen。
/// 可指定固定画布尺寸: 小于 Vt 时裁剪, 大于 Vt 时补默认空格。
pub struct VtScreen<'a> {
    vt: &'a Vt,
    cols: usize,
    rows: usize,
}

impl<'a> VtScreen<'a> {
    pub fn new(vt: &'a Vt) -> Self {
        let (cols, rows) = vt.size();
        Self { vt, cols, rows }
    }

    pub fn with_canvas(vt: &'a Vt, cols: usize, rows: usize) -> Self {
        Self { vt, cols, rows }
    }
}

impl<'a> Screen for VtScreen<'a> {
    fn cols(&self) -> usize {
        self.cols
    }

    fn rows(&self) -> usize {
        self.rows
    }

    fn cell(&self, row: usize, col: usize) -> CellView {
        if row >= self.rows || col >= self.cols {
            return CellView::default();
        }
        let (vt_cols, vt_rows) = self.vt.size();
        if row >= vt_rows || col >= vt_cols {
            return CellView::default();
        }
        let line = self.vt.line(row);
        let Some(cell) = line.cells().get(col) else {
            return CellView::default();
        };
        map_cell(cell)
    }

    fn cursor(&self) -> CursorView {
        let cursor = self.vt.cursor();
        if !cursor.visible || self.cols == 0 || self.rows == 0 {
            return CursorView {
                row: cursor.row,
                col: cursor.col,
                visible: false,
            };
        }
        CursorView {
            row: cursor.row.min(self.rows - 1),
            col: cursor.col.min(self.cols - 1),
            visible: true,
        }
    }
}

pub fn map_cell(cell: &avt::Cell) -> CellView {
    let pen = cell.pen();
    CellView {
        ch: cell.char(),
        width: cell.width(),
        fg: map_color(pen.foreground()),
        bg: map_color(pen.background()),
        attrs: map_pen(pen),
    }
}

fn map_pen(pen: &Pen) -> Attrs {
    Attrs {
        bold: pen.is_bold(),
        faint: pen.is_faint(),
        italic: pen.is_italic(),
        underline: pen.is_underline(),
        blink: pen.is_blink(),
        inverse: pen.is_inverse(),
        strikethrough: pen.is_strikethrough(),
    }
}

fn map_color(color: Option<AvtColor>) -> Option<Color> {
    color.map(|color| match color {
        AvtColor::Indexed(index) => Color::Indexed(index),
        AvtColor::RGB(rgb) => Color::Rgb(rgb.r, rgb.g, rgb.b),
    })
}

pub const BUILTIN_THEMES: &[&str] = &["default", "asciinema", "github-dark"];

pub fn builtin_theme_names() -> String {
    BUILTIN_THEMES.join(", ")
}

/// 按名称选择应用层内置主题。
pub fn builtin_theme(name: &str) -> Option<Theme> {
    match name {
        "default" => Some(Theme::default()),
        "asciinema" => Some(asciinema_theme()),
        "github-dark" => Some(github_dark_theme()),
        _ => None,
    }
}

/// 优先使用 CLI --theme; 否则读取 header term.theme, 缺失或非法时回退默认主题。
pub fn resolve_theme(header: &Header, cli_name: Option<&str>) -> Result<Theme, String> {
    if let Some(name) = cli_name {
        return builtin_theme(name).ok_or_else(|| {
            format!(
                "unknown theme {:?}; available themes: {}",
                name,
                builtin_theme_names()
            )
        });
    }
    Ok(parse_header_theme(&header.raw).unwrap_or_default())
}

pub fn parse_header_theme(header_raw: &str) -> Option<Theme> {
    let value: Value = serde_json::from_str(header_raw).ok()?;
    let theme_value = value.get("term")?.get("theme")?;
    parse_theme_value(theme_value)
}

fn parse_theme_value(value: &Value) -> Option<Theme> {
    let obj = value.as_object()?;
    let default = Theme::default();
    let fg = match obj.get("fg") {
        None => default.fg,
        Some(v) => parse_hex_color(v.as_str()?)?,
    };
    let bg = match obj.get("bg") {
        None => default.bg,
        Some(v) => parse_hex_color(v.as_str()?)?,
    };
    let palette = match obj.get("palette") {
        None => default.palette,
        Some(v) => parse_palette(v.as_str()?)?,
    };
    Some(Theme { fg, bg, palette })
}

pub fn parse_palette(text: &str) -> Option<[Rgb; 16]> {
    let parts: Vec<&str> = text.split(':').map(str::trim).collect();
    if parts.len() != 8 && parts.len() != 16 {
        return None;
    }
    let mut palette = [Rgb::new(0, 0, 0); 16];
    for (index, part) in parts.iter().enumerate() {
        palette[index] = parse_hex_color(part)?;
    }
    if parts.len() == 8 {
        // 8 色主题把高亮 8-15 复制为低 8 色。
        for index in 0..8 {
            palette[8 + index] = palette[index];
        }
    }
    Some(palette)
}

fn parse_hex_color(text: &str) -> Option<Rgb> {
    let hex = text.strip_prefix('#')?;
    if hex.len() != 6 || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
    let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
    let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
    Some(Rgb::new(r, g, b))
}

fn asciinema_theme() -> Theme {
    Theme {
        fg: Rgb::new(0xcc, 0xcc, 0xcc),
        bg: Rgb::new(0x12, 0x13, 0x14),
        palette: [
            Rgb::new(0x00, 0x00, 0x00),
            Rgb::new(0xdd, 0x3c, 0x69),
            Rgb::new(0x4e, 0xbf, 0x22),
            Rgb::new(0xdd, 0xaf, 0x3c),
            Rgb::new(0x26, 0xb0, 0xd7),
            Rgb::new(0xb9, 0x54, 0xe1),
            Rgb::new(0x54, 0xe1, 0xb9),
            Rgb::new(0xd9, 0xd9, 0xd9),
            Rgb::new(0x66, 0x66, 0x66),
            Rgb::new(0xf1, 0x4c, 0x4c),
            Rgb::new(0x23, 0xd1, 0x8b),
            Rgb::new(0xf5, 0xf5, 0x43),
            Rgb::new(0x3b, 0x8e, 0xea),
            Rgb::new(0xd6, 0x70, 0xd6),
            Rgb::new(0x29, 0xb8, 0xdb),
            Rgb::new(0xff, 0xff, 0xff),
        ],
    }
}

fn github_dark_theme() -> Theme {
    Theme {
        fg: Rgb::new(0xc9, 0xd1, 0xd9),
        bg: Rgb::new(0x0d, 0x11, 0x17),
        palette: [
            Rgb::new(0x48, 0x4f, 0x58),
            Rgb::new(0xff, 0x7b, 0x72),
            Rgb::new(0x3f, 0xb9, 0x50),
            Rgb::new(0xd2, 0x99, 0x22),
            Rgb::new(0x58, 0xa6, 0xff),
            Rgb::new(0xbc, 0x8c, 0xff),
            Rgb::new(0x39, 0xc5, 0xcf),
            Rgb::new(0xb1, 0xba, 0xc4),
            Rgb::new(0x6e, 0x76, 0x81),
            Rgb::new(0xff, 0xa1, 0x98),
            Rgb::new(0x56, 0xd3, 0x64),
            Rgb::new(0xe3, 0xb3, 0x41),
            Rgb::new(0x79, 0xc0, 0xff),
            Rgb::new(0xd2, 0xa8, 0xff),
            Rgb::new(0x56, 0xd4, 0xdd),
            Rgb::new(0xff, 0xff, 0xff),
        ],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use avt::Vt;
    use std::path::Path;

    fn header_with(theme_json: &str) -> Header {
        let raw = format!(
            r#"{{"version":3,"term":{{"cols":10,"rows":3,"theme":{theme_json}}}}}"#
        );
        let text = format!("{raw}\n");
        crate::cast::Cast::parse(Path::new("x.cast"), &text)
            .unwrap()
            .header
    }

    #[test]
    fn maps_cells_colors_attrs_and_width() {
        let mut vt = Vt::builder().size(6, 2).build();
        vt.feed_str(
            "\x1b[1;3;4;5;7;9;31;48;5;24mA\x1b[0m\x1b[2mB\x1b[0m\x1b[38;2;10;20;30m中\x1b[0m",
        );
        let screen = VtScreen::new(&vt);
        assert_eq!(screen.cols(), 6);
        assert_eq!(screen.rows(), 2);

        let cell = screen.cell(0, 0);
        assert_eq!(cell.ch, 'A');
        assert_eq!(cell.width, 1);
        assert_eq!(cell.fg, Some(Color::Indexed(1)));
        assert_eq!(cell.bg, Some(Color::Indexed(24)));
        assert!(cell.attrs.bold);
        assert!(!cell.attrs.faint);
        assert!(cell.attrs.italic);
        assert!(cell.attrs.underline);
        assert!(cell.attrs.blink);
        assert!(cell.attrs.inverse);
        assert!(cell.attrs.strikethrough);

        let faint = screen.cell(0, 1);
        assert_eq!(faint.ch, 'B');
        assert!(faint.attrs.faint);
        assert!(!faint.attrs.bold);

        let wide = screen.cell(0, 2);
        assert_eq!(wide.ch, '中');
        assert_eq!(wide.width, 2);
        assert_eq!(wide.fg, Some(Color::Rgb(10, 20, 30)));
        let tail = screen.cell(0, 3);
        assert_eq!(tail.width, 0);
    }

    #[test]
    fn cursor_clamps_and_canvas_crops_pads() {
        let mut vt = Vt::builder().size(4, 2).build();
        vt.feed_str("\x1b[1;4H");
        let screen = VtScreen::with_canvas(&vt, 6, 3);
        assert_eq!(screen.cols(), 6);
        assert_eq!(screen.rows(), 3);
        assert_eq!(screen.cell(2, 5).ch, ' ');
        assert_eq!(screen.cell(1, 3).ch, ' ');

        let cursor = screen.cursor();
        assert!(cursor.visible);
        assert_eq!((cursor.row, cursor.col), (0, 3));

        // col == cols 的越界光标应 clamp 到最后一列。
        vt.feed_str("\x1b[2;5H");
        let cursor = VtScreen::new(&vt).cursor();
        assert_eq!((cursor.row, cursor.col), (1, 3));

        vt.feed_str("\x1b[?25l");
        let hidden = VtScreen::with_canvas(&vt, 2, 1).cursor();
        assert!(!hidden.visible);

        let cropped = VtScreen::with_canvas(&vt, 2, 1);
        assert_eq!(cropped.cols(), 2);
        assert_eq!(cropped.rows(), 1);
        assert_eq!(cropped.cell(0, 0).ch, ' ');
    }

    #[test]
    fn header_theme_parses_8_and_16_and_falls_back() {
        let palette16 = "#000000:#010101:#020202:#030303:#040404:#050505:#060606:#070707:#080808:#090909:#0a0a0a:#0b0b0b:#0c0c0c:#0d0d0d:#0e0e0e:#0f0f0f";
        let json = format!(r##"{{"fg":"#112233","bg":"#445566","palette":"{palette16}"}}"##);
        let header = header_with(&json);
        let theme = parse_header_theme(&header.raw).unwrap();
        assert_eq!(theme.fg, Rgb::new(0x11, 0x22, 0x33));
        assert_eq!(theme.bg, Rgb::new(0x44, 0x55, 0x66));
        assert_eq!(theme.palette[0], Rgb::new(0, 0, 0));
        assert_eq!(theme.palette[15], Rgb::new(15, 15, 15));

        let palette8 = "#000000:#010101:#020202:#030303:#040404:#050505:#060606:#070707";
        let json = format!(r##"{{"fg":"#112233","bg":"#445566","palette":"{palette8}"}}"##);
        let header = header_with(&json);
        let theme = resolve_theme(&header, None).unwrap();
        assert_eq!(theme.palette[0], Rgb::new(0, 0, 0));
        assert_eq!(theme.palette[8], theme.palette[0]);
        assert_eq!(theme.palette[15], theme.palette[7]);

        let bad_palette = "#000000:#010101";
        let json = format!(r##"{{"fg":"#112233","bg":"#445566","palette":"{bad_palette}"}}"##);
        assert_eq!(resolve_theme(&header_with(&json), None).unwrap(), Theme::default());
        let bad_fg = r##"{"fg":"notacolor","bg":"#445566"}"##;
        assert_eq!(resolve_theme(&header_with(bad_fg), None).unwrap(), Theme::default());
        assert_eq!(resolve_theme(&header_with("{}"), None).unwrap(), Theme::default());
    }

    #[test]
    fn builtin_theme_selection_and_errors() {
        let header = header_with(r##"{"fg":"#112233","bg":"#445566"}"##);
        assert_eq!(
            resolve_theme(&header, Some("default")).unwrap(),
            Theme::default()
        );
        assert_ne!(
            resolve_theme(&header, Some("github-dark")).unwrap(),
            Theme::default()
        );
        assert_ne!(
            resolve_theme(&header, Some("asciinema")).unwrap(),
            Theme::default()
        );
        assert_eq!(builtin_theme("nope"), None);
        let err = resolve_theme(&header, Some("nope")).unwrap_err();
        assert!(err.contains("nope"));
        assert!(err.contains("github-dark"));
    }
}
