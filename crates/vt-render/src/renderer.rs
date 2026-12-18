//! 终端网格到 RGBA 帧的渲染器。

use std::collections::HashMap;

use tiny_skia::{Paint, Pixmap, Rect, Transform};

use crate::boxdraw;
use crate::font::{CachedGlyph, FaceSlot, FontLibrary, GlyphKey, GlyphKind};
use crate::types::{
    Attrs, CellView, Color, CursorView, RenderOptions, RgbaFrame, Rgb, Screen, Theme,
};

const FAINT_MIX: f32 = 0.55;

/// 持有字体库、度量与字形缓存, 逐帧复用。
pub struct Renderer {
    options: RenderOptions,
    font: FontLibrary,
    scale_ctx: swash::scale::ScaleContext,
    cell_w: f32,
    cell_h: f32,
    baseline_offset_hi: f32,
    glyph_cache: HashMap<GlyphKey, CachedGlyph>,
    face_cache: HashMap<(u32, bool, bool), Option<FaceSlot>>,
    cells: Vec<CellView>,
    fg: Vec<Rgb>,
    bg: Vec<Rgb>,
    pixmap: Option<Pixmap>,
}

impl Renderer {
    pub fn new(options: RenderOptions) -> Result<Self, String> {
        if !options.font_size_px.is_finite() || options.font_size_px <= 0.0 {
            return Err("font_size_px must be a finite positive number".to_string());
        }
        if !options.line_height.is_finite() || options.line_height <= 0.0 {
            return Err("line_height must be a finite positive number".to_string());
        }
        if !options.padding_px.is_finite() || options.padding_px < 0.0 {
            return Err("padding_px must be a finite non-negative number".to_string());
        }
        if options.supersample == 0 {
            return Err("supersample must be >= 1".to_string());
        }

        let font = FontLibrary::load(&options)?;
        let scale = options.supersample as f32;
        let font_size_hi = options.font_size_px * scale;
        let (advance_hi, ascent_hi, descent_hi) = font.cell_metrics(font_size_hi)?;
        let cell_w = advance_hi / scale;
        let cell_h = options.font_size_px * options.line_height;
        let cell_h_hi = cell_h * scale;
        let baseline_offset_hi = (cell_h_hi - (ascent_hi + descent_hi)) * 0.5 + ascent_hi;

        let max_faces = font.face_count().saturating_mul(4).clamp(8, 64);
        Ok(Self {
            options,
            font,
            scale_ctx: swash::scale::ScaleContext::with_max_entries(max_faces),
            cell_w,
            cell_h,
            baseline_offset_hi,
            glyph_cache: HashMap::with_capacity(256),
            face_cache: HashMap::with_capacity(128),
            cells: Vec::new(),
            fg: Vec::new(),
            bg: Vec::new(),
            pixmap: None,
        })
    }

    pub fn options(&self) -> &RenderOptions {
        &self.options
    }

    /// 逻辑尺寸下的单元格宽高(px)。
    pub fn cell_size(&self) -> (f32, f32) {
        (self.cell_w, self.cell_h)
    }

    /// 给定网格的逻辑输出尺寸(px, 逻辑像素而非 supersample 后的尺寸)。
    pub fn frame_size(&self, cols: usize, rows: usize) -> (u32, u32) {
        self.frame_dims(cols, rows).unwrap_or((u32::MAX, u32::MAX))
    }

    /// 当前缓存中的字形数量, 用于诊断缓存命中。
    pub fn glyph_cache_len(&self) -> usize {
        self.glyph_cache.len()
    }

    fn frame_dims(&self, cols: usize, rows: usize) -> Result<(u32, u32), String> {
        let pad = self.options.padding_px as f64;
        let w = cols as f64 * self.cell_w as f64 + 2.0 * pad;
        let h = rows as f64 * self.cell_h as f64 + 2.0 * pad;
        if !w.is_finite() || !h.is_finite() || w < 0.0 || h < 0.0 {
            return Err("invalid frame dimensions".to_string());
        }
        if w > u32::MAX as f64 || h > u32::MAX as f64 {
            return Err("frame dimensions overflow".to_string());
        }
        Ok((w.round() as u32, h.round() as u32))
    }

    pub fn render<S: Screen>(&mut self, screen: &S) -> Result<RgbaFrame, String> {
        let mut frame = RgbaFrame {
            width: 0,
            height: 0,
            pixels: Vec::new(),
        };
        self.render_into(screen, &mut frame)?;
        Ok(frame)
    }

    /// 渲染到调用方提供的 frame, 复用 pixels 的容量。
    pub fn render_into<S: Screen>(
        &mut self,
        screen: &S,
        frame: &mut RgbaFrame,
    ) -> Result<(), String> {
        let cols = screen.cols();
        let rows = screen.rows();
        let (target_w, target_h) = self.frame_dims(cols, rows)?;
        let ss = self.options.supersample;
        let hi_w = target_w
            .checked_mul(ss)
            .ok_or_else(|| "frame width overflow with supersample".to_string())?;
        let hi_h = target_h
            .checked_mul(ss)
            .ok_or_else(|| "frame height overflow with supersample".to_string())?;

        let out_len = (target_w as usize)
            .checked_mul(target_h as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| "frame size overflow".to_string())?;
        let hi_len = (hi_w as usize)
            .checked_mul(hi_h as usize)
            .and_then(|v| v.checked_mul(4))
            .ok_or_else(|| "frame size overflow".to_string())?;
        if hi_len > 512 * 1024 * 1024 {
            return Err("frame is too large to render".to_string());
        }

        frame.width = target_w;
        frame.height = target_h;
        if hi_w == 0 || hi_h == 0 {
            frame.pixels.clear();
            return Ok(());
        }

        let count = cols
            .checked_mul(rows)
            .ok_or_else(|| "screen grid size overflow".to_string())?;
        self.cells.clear();
        if self.cells.capacity() < count {
            self.cells.reserve(count - self.cells.len());
        }
        for row in 0..rows {
            for col in 0..cols {
                self.cells.push(screen.cell(row, col));
            }
        }

        let cursor = screen.cursor();
        let cursor_target = self.cursor_target(cursor, cols, rows);

        let theme = &self.options.theme;
        self.fg.resize(count, theme.fg);
        self.bg.resize(count, theme.bg);
        for row in 0..rows {
            let base = row * cols;
            self.fg[base..base + cols].fill(theme.fg);
            self.bg[base..base + cols].fill(theme.bg);
            let mut col = 0;
            while col < cols {
                let idx = base + col;
                let cell = self.cells[idx];
                if cell.width == 0 {
                    let is_cursor = matches!(cursor_target, Some((cr, hc, _)) if cr == row && col == hc);
                    if is_cursor {
                        self.fg[idx] = theme.bg;
                        self.bg[idx] = theme.fg;
                    } else if col > 0 {
                        self.fg[idx] = self.fg[idx - 1];
                        self.bg[idx] = self.bg[idx - 1];
                    }
                    col += 1;
                    continue;
                }
                let span = if cell.width >= 2 { 2 } else { 1 };
                let span = span.min(cols - col);
                let is_cursor = matches!(cursor_target, Some((cr, hc, _)) if cr == row && col == hc);
                let (fg, bg) = resolve_cell_colors(cell, theme, is_cursor);
                for k in 0..span {
                    self.fg[idx + k] = fg;
                    self.bg[idx + k] = bg;
                }
                col += span;
            }
        }

        let reusable = self
            .pixmap
            .as_ref()
            .map(|p| p.width() == hi_w && p.height() == hi_h)
            .unwrap_or(false);
        let mut pixmap = if reusable {
            self.pixmap.take().unwrap()
        } else {
            Pixmap::new(hi_w, hi_h)
                .ok_or_else(|| "failed to allocate frame pixmap".to_string())?
        };
        let bg = theme.bg;
        pixmap.fill(tiny_skia::Color::from_rgba8(bg.r, bg.g, bg.b, 255));

        let scale = ss as f32;
        let pad_hi = self.options.padding_px * scale;
        let cell_w_hi = self.cell_w * scale;
        let cell_h_hi = self.cell_h * scale;
        let font_size_hi = self.options.font_size_px * scale;

        // 背景按连续相同色合并绘制。
        for row in 0..rows {
            let y0 = pad_hi + row as f32 * cell_h_hi;
            let y1 = y0 + cell_h_hi;
            let base = row * cols;
            let mut col = 0;
            while col < cols {
                let color = self.bg[base + col];
                let start = col;
                col += 1;
                while col < cols && self.bg[base + col] == color {
                    col += 1;
                }
                if color == theme.bg {
                    continue;
                }
                let x0 = pad_hi + start as f32 * cell_w_hi;
                let x1 = pad_hi + col as f32 * cell_w_hi;
                fill_rect(&mut pixmap, x0, y0, x1, y1, color);
            }
        }

        // 文本、盒线、下划线与删除线。
        for row in 0..rows {
            let row_y0 = pad_hi + row as f32 * cell_h_hi;
            let baseline = row_y0 + self.baseline_offset_hi;
            let base = row * cols;
            let mut col = 0;
            while col < cols {
                let idx = base + col;
                let cell = self.cells[idx];
                let span = if cell.width >= 2 {
                    if col + 1 < cols {
                        2
                    } else {
                        1
                    }
                } else {
                    1
                };
                if cell.width == 0 {
                    col += 1;
                    continue;
                }
                let x0 = pad_hi + col as f32 * cell_w_hi;
                let x1 = x0 + span as f32 * cell_w_hi;
                let fg = self.fg[idx];
                let attrs = cell.attrs;
                let ch = cell.ch;
                if !ch.is_whitespace() && !ch.is_control() {
                    if let Some((mask, rounded, heavy)) = boxdraw::art_of(ch) {
                        boxdraw::draw(
                            &mut pixmap,
                            x0,
                            row_y0,
                            x1,
                            row_y0 + cell_h_hi,
                            mask,
                            rounded,
                            heavy,
                            fg,
                            attrs.bold,
                            font_size_hi,
                        );
                    } else {
                        self.draw_glyph(
                            &mut pixmap, ch, fg, attrs, x0, x1, baseline, font_size_hi,
                        );
                    }
                }
                if attrs.underline || attrs.strikethrough {
                    let thick = (font_size_hi * 0.07).max(1.0);
                    let max_y = (row_y0 + cell_h_hi - thick).max(row_y0);
                    if attrs.underline {
                        let y = (row_y0 + cell_h_hi * 0.86).clamp(row_y0, max_y);
                        fill_rect(&mut pixmap, x0, y, x1, y + thick, fg);
                    }
                    if attrs.strikethrough {
                        let y = (baseline - font_size_hi * 0.28).clamp(row_y0, max_y);
                        fill_rect(&mut pixmap, x0, y, x1, y + thick, fg);
                    }
                }
                col += span;
            }
        }

        let pixel_data = pixmap.data();
        if ss == 1 {
            premultiplied_to_straight(pixel_data, &mut frame.pixels);
        } else {
            downsample_premultiplied(
                pixel_data,
                target_w,
                target_h,
                ss,
                &mut frame.pixels,
            );
        }
        debug_assert_eq!(frame.pixels.len(), out_len);
        self.pixmap = Some(pixmap);
        Ok(())
    }

    fn cursor_target(
        &self,
        cursor: CursorView,
        cols: usize,
        rows: usize,
    ) -> Option<(usize, usize, usize)> {
        if !self.options.draw_cursor || !cursor.visible || cols == 0 || rows == 0 {
            return None;
        }
        let row = cursor.row.min(rows - 1);
        let col = cursor.col.min(cols - 1);
        let cell = self.cells[row * cols + col];
        let (head, mut span) = if cell.width == 0 && col > 0 {
            let prev = self.cells[row * cols + col - 1];
            if prev.width >= 2 {
                (col - 1, 2)
            } else {
                (col, 1)
            }
        } else if cell.width >= 2 {
            (col, 2)
        } else {
            (col, 1)
        };
        span = span.min(cols - head);
        Some((row, head, span))
    }

    fn resolve_face(&mut self, ch: char, bold: bool, italic: bool) -> Option<FaceSlot> {
        let key = (ch as u32, bold, italic);
        if let Some(found) = self.face_cache.get(&key) {
            return *found;
        }
        let found = self.font.resolve_char(ch, bold, italic);
        self.face_cache.insert(key, found);
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_glyph(
        &mut self,
        pixmap: &mut Pixmap,
        ch: char,
        fg: Rgb,
        attrs: Attrs,
        x0: f32,
        x1: f32,
        baseline: f32,
        font_size_hi: f32,
    ) {
        let Some(face) = self.resolve_face(ch, attrs.bold, attrs.italic) else {
            return;
        };
        let key = GlyphKey {
            face: face.id,
            ch: ch as u32,
            bold: attrs.bold,
            italic: attrs.italic,
            size_bits: font_size_hi.to_bits(),
            supersample: self.options.supersample,
        };
        if !self.glyph_cache.contains_key(&key) {
            let glyph = self
                .font
                .rasterize(&mut self.scale_ctx, face, ch, font_size_hi);
            self.glyph_cache.insert(key, glyph);
        }
        let Some(glyph) = self.glyph_cache.get(&key) else {
            return;
        };
        if glyph.is_empty() {
            return;
        }
        let gx = (x0 + glyph.left as f32).round() as i32;
        let gy = (baseline - glyph.top as f32).round() as i32;
        let clip_x0 = x0.floor() as i32;
        let clip_x1 = x1.ceil() as i32;
        blend_glyph(pixmap, glyph, gx, gy, fg, clip_x0, clip_x1);
    }
}

fn resolve_cell_colors(cell: CellView, theme: &Theme, is_cursor: bool) -> (Rgb, Rgb) {
    let mut fg = resolve_color(cell.fg, theme.fg, &theme.palette);
    let mut bg = resolve_color(cell.bg, theme.bg, &theme.palette);
    if cell.attrs.inverse {
        std::mem::swap(&mut fg, &mut bg);
    }
    if cell.attrs.faint {
        fg = mix_rgb(fg, bg, FAINT_MIX);
    }
    if is_cursor {
        std::mem::swap(&mut fg, &mut bg);
    }
    (fg, bg)
}

fn resolve_color(color: Option<Color>, default: Rgb, palette: &[Rgb; 16]) -> Rgb {
    match color {
        None => default,
        Some(Color::Rgb(r, g, b)) => Rgb::new(r, g, b),
        Some(Color::Indexed(index)) => indexed_color(index, palette),
    }
}

fn indexed_color(index: u8, palette: &[Rgb; 16]) -> Rgb {
    match index {
        0..=15 => palette[index as usize],
        16..=231 => {
            const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let v = index - 16;
            let r = (v / 36) as usize;
            let g = ((v % 36) / 6) as usize;
            let b = (v % 6) as usize;
            Rgb::new(LEVELS[r], LEVELS[g], LEVELS[b])
        }
        232..=255 => {
            let level = 8 + 10 * (index - 232);
            Rgb::new(level, level, level)
        }
    }
}

fn mix_rgb(a: Rgb, b: Rgb, t: f32) -> Rgb {
    let mix = |x: u8, y: u8| -> u8 {
        (x as f32 * (1.0 - t) + y as f32 * t).round().clamp(0.0, 255.0) as u8
    };
    Rgb::new(mix(a.r, b.r), mix(a.g, b.g), mix(a.b, b.b))
}

fn fill_rect(pixmap: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, color: Rgb) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let Some(rect) = Rect::from_xywh(x0, y0, x1 - x0, y1 - y0) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, 255);
    paint.anti_alias = false;
    pixmap.fill_rect(rect, &paint, Transform::identity(), None);
}

fn blend_glyph(
    pixmap: &mut Pixmap,
    glyph: &CachedGlyph,
    gx: i32,
    gy: i32,
    fg: Rgb,
    clip_x0: i32,
    clip_x1: i32,
) {
    let pw = pixmap.width() as i32;
    let ph = pixmap.height() as i32;
    if pw <= 0 || ph <= 0 {
        return;
    }
    let gw = glyph.width as i32;
    let gh = glyph.height as i32;
    let data = pixmap.data_mut();
    match &glyph.kind {
        GlyphKind::Empty => {}
        GlyphKind::Mask(mask) => {
            if mask.len() < (glyph.width as usize * glyph.height as usize) {
                return;
            }
            for sy in 0..gh {
                let dy = gy + sy;
                if dy < 0 || dy >= ph {
                    continue;
                }
                let mask_row = sy as usize * glyph.width as usize;
                for sx in 0..gw {
                    let dx = gx + sx;
                    if dx < 0 || dx >= pw || dx < clip_x0 || dx >= clip_x1 {
                        continue;
                    }
                    let a = mask[mask_row + sx as usize] as u32;
                    if a == 0 {
                        continue;
                    }
                    let off = ((dy * pw + dx) * 4) as usize;
                    let dst = &mut data[off..off + 4];
                    let inv = 255 - a;
                    dst[0] = ((fg.r as u32 * a + dst[0] as u32 * inv + 127) / 255) as u8;
                    dst[1] = ((fg.g as u32 * a + dst[1] as u32 * inv + 127) / 255) as u8;
                    dst[2] = ((fg.b as u32 * a + dst[2] as u32 * inv + 127) / 255) as u8;
                    dst[3] = 255;
                }
            }
        }
        GlyphKind::Color {
            data: src,
            premultiplied,
        } => {
            if src.len() < glyph.width as usize * glyph.height as usize * 4 {
                return;
            }
            for sy in 0..gh {
                let dy = gy + sy;
                if dy < 0 || dy >= ph {
                    continue;
                }
                let row_base = sy as usize * glyph.width as usize * 4;
                for sx in 0..gw {
                    let dx = gx + sx;
                    if dx < 0 || dx >= pw || dx < clip_x0 || dx >= clip_x1 {
                        continue;
                    }
                    let so = row_base + sx as usize * 4;
                    let sa = src[so + 3] as u32;
                    if sa == 0 {
                        continue;
                    }
                    let off = ((dy * pw + dx) * 4) as usize;
                    let dst = &mut data[off..off + 4];
                    let inv = 255 - sa;
                    for c in 0..3 {
                        let s = if *premultiplied {
                            src[so + c] as u32 + (dst[c] as u32 * inv + 127) / 255
                        } else {
                            (src[so + c] as u32 * sa + dst[c] as u32 * inv + 127) / 255
                        };
                        dst[c] = s.min(255) as u8;
                    }
                    dst[3] = 255;
                }
            }
        }
    }
}

fn premultiplied_to_straight(src: &[u8], out: &mut Vec<u8>) {
    out.clear();
    out.reserve(src.len());
    for p in src.chunks_exact(4) {
        let a = p[3];
        if a == 255 {
            out.extend_from_slice(&[p[0], p[1], p[2], 255]);
        } else if a == 0 {
            out.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            let inv = |v: u8| -> u8 {
                ((v as u32 * 255 + a as u32 / 2) / a as u32).min(255) as u8
            };
            out.extend_from_slice(&[inv(p[0]), inv(p[1]), inv(p[2]), a]);
        }
    }
}

fn downsample_premultiplied(
    src: &[u8],
    dst_w: u32,
    dst_h: u32,
    factor: u32,
    out: &mut Vec<u8>,
) {
    let src_w = dst_w as u64 * factor as u64;
    let dst_len = dst_w as usize * dst_h as usize * 4;
    out.clear();
    out.resize(dst_len, 0);
    let area = factor as u64 * factor as u64;
    for dy in 0..dst_h as u64 {
        for dx in 0..dst_w as u64 {
            let mut sum = [0u64; 4];
            for by in 0..factor as u64 {
                let sy = dy * factor as u64 + by;
                let row_base = sy * src_w * 4;
                for bx in 0..factor as u64 {
                    let sx = dx * factor as u64 + bx;
                    let so = (row_base + sx * 4) as usize;
                    if so + 4 > src.len() {
                        continue;
                    }
                    for c in 0..4 {
                        sum[c] += src[so + c] as u64;
                    }
                }
            }
            let avg = |v: u64| -> u32 { ((v + area / 2) / area) as u32 };
            let pa = avg(sum[3]);
            let pr = avg(sum[0]);
            let pg = avg(sum[1]);
            let pb = avg(sum[2]);
            let o = ((dy * dst_w as u64 + dx) * 4) as usize;
            let dst = &mut out[o..o + 4];
            if pa == 0 {
                dst.fill(0);
            } else if pa >= 255 {
                dst[0] = pr.min(255) as u8;
                dst[1] = pg.min(255) as u8;
                dst[2] = pb.min(255) as u8;
                dst[3] = 255;
            } else {
                let un = |v: u32| -> u8 { ((v * 255 + pa / 2) / pa).min(255) as u8 };
                dst[0] = un(pr);
                dst[1] = un(pg);
                dst[2] = un(pb);
                dst[3] = pa as u8;
            }
        }
    }
}
