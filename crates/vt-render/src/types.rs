//! 公共输入输出类型与 owned 网格实现。

/// sRGB 颜色。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }
}

/// 终端颜色: 16/256 索引色或真彩色。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Color {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// 单元格文本属性。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub bold: bool,
    pub faint: bool,
    pub italic: bool,
    pub underline: bool,
    pub blink: bool,
    pub inverse: bool,
    pub strikethrough: bool,
}

/// 渲染器看到的一个单元格。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CellView {
    pub ch: char,
    /// 1=单格, 2=宽字符头, 0=宽字符尾/不绘制。
    pub width: u8,
    /// None 表示使用主题默认前景。
    pub fg: Option<Color>,
    /// None 表示使用主题默认背景。
    pub bg: Option<Color>,
    pub attrs: Attrs,
}

impl Default for CellView {
    fn default() -> Self {
        Self {
            ch: ' ',
            width: 1,
            fg: None,
            bg: None,
            attrs: Attrs::default(),
        }
    }
}

impl CellView {
    pub fn new(ch: char) -> Self {
        Self {
            ch,
            ..Self::default()
        }
    }

    pub fn wide_head(ch: char) -> Self {
        Self {
            ch,
            width: 2,
            ..Self::default()
        }
    }

    pub fn wide_tail() -> Self {
        Self {
            ch: ' ',
            width: 0,
            ..Self::default()
        }
    }
}

/// 光标状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CursorView {
    pub row: usize,
    pub col: usize,
    pub visible: bool,
}

impl Default for CursorView {
    fn default() -> Self {
        Self {
            row: 0,
            col: 0,
            visible: false,
        }
    }
}

/// 调用方提供的终端屏幕抽象。
pub trait Screen {
    fn cols(&self) -> usize;
    fn rows(&self) -> usize;
    fn cell(&self, row: usize, col: usize) -> CellView;
    fn cursor(&self) -> CursorView;
}

/// 默认主题: 深色终端配色。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Theme {
    pub fg: Rgb,
    pub bg: Rgb,
    pub palette: [Rgb; 16],
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            fg: Rgb::new(0xd4, 0xd4, 0xd4),
            bg: Rgb::new(0x1e, 0x1e, 0x1e),
            palette: [
                Rgb::new(0x00, 0x00, 0x00),
                Rgb::new(0xcd, 0x31, 0x31),
                Rgb::new(0x0d, 0xbc, 0x79),
                Rgb::new(0xe5, 0xe5, 0x10),
                Rgb::new(0x24, 0x72, 0xc8),
                Rgb::new(0xbc, 0x3f, 0xbc),
                Rgb::new(0x11, 0xa8, 0xcd),
                Rgb::new(0xe5, 0xe5, 0xe5),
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
}

/// 默认主字体族优先级。
pub const DEFAULT_FONT_FAMILIES: &[&str] = &[
    "JetBrainsMono Nerd Font Mono",
    "JetBrainsMonoNL Nerd Font Mono",
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Menlo",
    "Consolas",
    "monospace",
];

/// 默认 fallback 字体族优先级, 覆盖 CJK、符号与 emoji。
pub const DEFAULT_FALLBACK_FAMILIES: &[&str] = &[
    "Noto Sans CJK SC",
    "Noto Sans CJK JP",
    "Noto Sans Mono CJK SC",
    "WenQuanYi Micro Hei",
    "PingFang SC",
    "Hiragino Sans GB",
    "Microsoft YaHei",
    "Noto Color Emoji",
    "Apple Color Emoji",
    "Segoe UI Emoji",
    "Noto Sans Symbols 2",
    "Noto Sans Symbols",
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
];

/// 渲染选项。
#[derive(Clone, Debug, PartialEq)]
pub struct RenderOptions {
    pub font_families: Vec<String>,
    pub fallback_families: Vec<String>,
    pub font_size_px: f32,
    pub line_height: f32,
    pub padding_px: f32,
    pub theme: Theme,
    pub draw_cursor: bool,
    /// 1=不放大; >1 以整数倍渲染后做区域平均下采样。
    pub supersample: u32,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            font_families: DEFAULT_FONT_FAMILIES.iter().map(|s| (*s).to_string()).collect(),
            fallback_families: DEFAULT_FALLBACK_FAMILIES.iter().map(|s| (*s).to_string()).collect(),
            font_size_px: 16.0,
            line_height: 1.25,
            padding_px: 8.0,
            theme: Theme::default(),
            draw_cursor: true,
            supersample: 1,
        }
    }
}

/// 输出的 RGBA8 帧, 所有像素为直通(non-premultiplied)alpha。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RgbaFrame {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl RgbaFrame {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    pub fn pixel(&self, x: u32, y: u32) -> Option<[u8; 4]> {
        if x >= self.width || y >= self.height {
            return None;
        }
        let i = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels.get(i..i + 4).map(|p| [p[0], p[1], p[2], p[3]])
    }
}

/// 简单 owned 网格实现, 方便示例与测试。
#[derive(Clone, Debug)]
pub struct Grid {
    cols: usize,
    rows: usize,
    cells: Vec<CellView>,
    cursor: CursorView,
}

impl Grid {
    pub fn new(cols: usize, rows: usize) -> Self {
        Self {
            cols,
            rows,
            cells: vec![CellView::default(); cols * rows],
            cursor: CursorView::default(),
        }
    }

    pub fn set_cell(&mut self, row: usize, col: usize, cell: CellView) {
        if row < self.rows && col < self.cols {
            self.cells[row * self.cols + col] = cell;
        }
    }

    pub fn cell_mut(&mut self, row: usize, col: usize) -> Option<&mut CellView> {
        if row < self.rows && col < self.cols {
            Some(&mut self.cells[row * self.cols + col])
        } else {
            None
        }
    }

    pub fn clear(&mut self) {
        for cell in &mut self.cells {
            *cell = CellView::default();
        }
        self.cursor = CursorView::default();
    }

    pub fn set_cursor(&mut self, row: usize, col: usize, visible: bool) {
        self.cursor = CursorView { row, col, visible };
    }

    pub fn cursor(&self) -> CursorView {
        self.cursor
    }
}

impl Screen for Grid {
    fn cols(&self) -> usize {
        self.cols
    }

    fn rows(&self) -> usize {
        self.rows
    }

    fn cell(&self, row: usize, col: usize) -> CellView {
        if row < self.rows && col < self.cols {
            self.cells[row * self.cols + col]
        } else {
            CellView::default()
        }
    }

    fn cursor(&self) -> CursorView {
        self.cursor
    }
}
