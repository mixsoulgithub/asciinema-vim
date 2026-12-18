//! 常用盒线字符的矢量绘制, 保证跨格连接与宽度一致。

use tiny_skia::{LineCap, LineJoin, Paint, PathBuilder, Pixmap, Stroke, Transform};

use crate::types::Rgb;

const L: u8 = 1;
const R: u8 = 2;
const U: u8 = 4;
const D: u8 = 8;

/// 返回 (方向掩码, 是否圆角, 是否粗线)。
pub(crate) fn art_of(ch: char) -> Option<(u8, bool, bool)> {
    Some(match ch {
        '─' => (L | R, false, false),
        '│' => (U | D, false, false),
        '┌' => (D | R, false, false),
        '┐' => (D | L, false, false),
        '└' => (U | R, false, false),
        '┘' => (U | L, false, false),
        '├' => (U | D | R, false, false),
        '┤' => (U | D | L, false, false),
        '┬' => (L | R | D, false, false),
        '┴' => (L | R | U, false, false),
        '┼' => (L | R | U | D, false, false),
        '╭' => (D | R, true, false),
        '╮' => (D | L, true, false),
        '╰' => (U | R, true, false),
        '╯' => (U | L, true, false),
        '━' => (L | R, false, true),
        '┃' => (U | D, false, true),
        '┏' => (D | R, false, true),
        '┓' => (D | L, false, true),
        '┗' => (U | R, false, true),
        '┛' => (U | L, false, true),
        '┣' => (U | D | R, false, true),
        '┫' => (U | D | L, false, true),
        '┳' => (L | R | D, false, true),
        '┻' => (L | R | U, false, true),
        '╋' => (L | R | U | D, false, true),
        _ => return None,
    })
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn draw(
    pixmap: &mut Pixmap,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    mask: u8,
    rounded: bool,
    heavy: bool,
    color: Rgb,
    bold: bool,
    font_size_hi: f32,
) {
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    let mx = (x0 + x1) * 0.5;
    let my = (y0 + y1) * 0.5;
    let mut pb = PathBuilder::new();
    let hbits = mask & (L | R);
    let vbits = mask & (U | D);

    if rounded && mask.count_ones() == 2 && hbits != 0 && vbits != 0 {
        let radius = ((x1 - x0).min(y1 - y0) * 0.25).max(1.0);
        let hx = if hbits == R { x1 } else { x0 };
        let cy = if vbits == D { my + radius } else { my - radius };
        let vy = if vbits == D { y1 } else { y0 };
        pb.move_to(hx, my);
        pb.quad_to(mx, my, mx, cy);
        pb.line_to(mx, vy);
    } else if hbits.count_ones() == 1 && vbits.count_ones() == 1 {
        let hx = if hbits == R { x1 } else { x0 };
        let vy = if vbits == D { y1 } else { y0 };
        pb.move_to(hx, my);
        pb.line_to(mx, my);
        pb.line_to(mx, vy);
    } else {
        match hbits {
            x if x == (L | R) => {
                pb.move_to(x0, my);
                pb.line_to(x1, my);
            }
            L => {
                pb.move_to(x0, my);
                pb.line_to(mx, my);
            }
            R => {
                pb.move_to(mx, my);
                pb.line_to(x1, my);
            }
            _ => {}
        }
        match vbits {
            x if x == (U | D) => {
                pb.move_to(mx, y0);
                pb.line_to(mx, y1);
            }
            U => {
                pb.move_to(mx, y0);
                pb.line_to(mx, my);
            }
            D => {
                pb.move_to(mx, my);
                pb.line_to(mx, y1);
            }
            _ => {}
        }
    }

    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color_rgba8(color.r, color.g, color.b, 255);
    paint.anti_alias = true;
    let mut width = (font_size_hi * 0.08).max(1.0);
    if heavy {
        width *= 2.0;
    }
    if bold {
        width *= 1.25;
    }
    let stroke = Stroke {
        width,
        line_cap: LineCap::Butt,
        line_join: LineJoin::Miter,
        ..Stroke::default()
    };
    pixmap.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}
