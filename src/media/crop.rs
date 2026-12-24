use vt_render::RgbaFrame;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CellRect {
    pub col: usize,
    pub row: usize,
    pub cols: usize,
    pub rows: usize,
}

impl CellRect {
    // 由包含端点的两角点构造归一化矩形
    pub fn from_corners(col0: usize, row0: usize, col1: usize, row1: usize) -> CellRect {
        let col = col0.min(col1);
        let row = row0.min(row1);
        let right = col0.max(col1);
        let bottom = row0.max(row1);
        CellRect {
            col,
            row,
            cols: right - col + 1,
            rows: bottom - row + 1,
        }
    }

    pub fn right(&self) -> usize {
        self.col.saturating_add(self.cols)
    }

    pub fn bottom(&self) -> usize {
        self.row.saturating_add(self.rows)
    }

    #[allow(dead_code)]
    pub fn clipped_to(&self, max_cols: usize, max_rows: usize) -> Option<CellRect> {
        if max_cols == 0 || max_rows == 0 {
            return None;
        }
        let col = self.col.min(max_cols);
        let row = self.row.min(max_rows);
        let right = self.right().min(max_cols);
        let bottom = self.bottom().min(max_rows);
        if right <= col || bottom <= row {
            return None;
        }
        Some(CellRect {
            col,
            row,
            cols: right - col,
            rows: bottom - row,
        })
    }
}

// 两个包含端点 clamp 到可见网格后归一化
pub fn rect_from_clamped_corners(
    max_cols: usize,
    max_rows: usize,
    col0: usize,
    row0: usize,
    col1: usize,
    row1: usize,
) -> Option<CellRect> {
    if max_cols == 0 || max_rows == 0 {
        return None;
    }
    let c0 = col0.min(max_cols - 1);
    let r0 = row0.min(max_rows - 1);
    let c1 = col1.min(max_cols - 1);
    let r1 = row1.min(max_rows - 1);
    Some(CellRect::from_corners(c0, r0, c1, r1))
}

#[allow(dead_code)]
pub fn clamp_point_to_canvas(
    col: usize,
    row: usize,
    max_cols: usize,
    max_rows: usize,
) -> Option<(usize, usize)> {
    if max_cols == 0 || max_rows == 0 {
        return None;
    }
    Some((col.min(max_cols - 1), row.min(max_rows - 1)))
}

// 解析严格的 col,row,cols,rows 指定,CLI 与 TUI colon 命令共用
pub fn parse_crop_spec(spec: &str) -> Result<CellRect, String> {
    let error = || {
        format!(
            "crop must be col,row,cols,rows with cols>=1 rows>=1, got {:?}",
            spec
        )
    };
    let parts: Vec<&str> = spec.split(',').collect();
    if parts.len() != 4 {
        return Err(error());
    }
    let mut values = [0usize; 4];
    for (slot, part) in values.iter_mut().zip(parts) {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(error());
        }
        *slot = part.parse::<usize>().map_err(|_| error())?;
    }
    if values[2] == 0 || values[3] == 0 {
        return Err(error());
    }
    Ok(CellRect {
        col: values[0],
        row: values[1],
        cols: values[2],
        rows: values[3],
    })
}

// TUI 叠加层输入,不修改录制帧状态
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CropOverlay {
    pub active: Option<CellRect>,
    pub candidate: Option<CellRect>,
    pub cursor: Option<(usize, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PixelRect {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
}

impl PixelRect {
    pub fn width(&self) -> u32 {
        self.right - self.left
    }

    pub fn height(&self) -> u32 {
        self.bottom - self.top
    }
}

// 与 main/render 布局一致的可见 cast 画布尺寸
pub fn visible_canvas_size(
    vt_cols: usize,
    vt_rows: usize,
    host_cols: usize,
    host_rows: usize,
    hud_active: bool,
) -> (usize, usize) {
    let canvas_rows = if hud_active && host_rows >= 4 {
        host_rows - 3
    } else if host_rows >= 3 {
        host_rows - 2
    } else {
        host_rows.saturating_sub(1)
    };
    (vt_cols.min(host_cols), vt_rows.min(canvas_rows))
}

pub fn render_canvas_size(
    base_cols: usize,
    base_rows: usize,
    crop: Option<CellRect>,
) -> (usize, usize) {
    match crop {
        Some(rect) => (base_cols.max(rect.right()), base_rows.max(rect.bottom())),
        None => (base_cols, base_rows),
    }
}

// 按渲染器 cell 尺寸与 padding 计算闭区间 cell 矩形的完整像素范围
pub fn cell_rect_pixels(
    rect: CellRect,
    cell_size: (f32, f32),
    padding_px: f32,
    frame_width: u32,
    frame_height: u32,
) -> Result<PixelRect, String> {
    let (cell_w, cell_h) = cell_size;
    if !cell_w.is_finite() || cell_w <= 0.0 || !cell_h.is_finite() || cell_h <= 0.0 {
        return Err("invalid renderer cell size".to_string());
    }
    if !padding_px.is_finite() || padding_px < 0.0 {
        return Err("invalid renderer padding".to_string());
    }
    let pad = padding_px as f64;
    let cw = cell_w as f64;
    let ch = cell_h as f64;
    let clamp_x = |value: f64| -> u32 { value.round().clamp(0.0, frame_width as f64) as u32 };
    let clamp_y = |value: f64| -> u32 { value.round().clamp(0.0, frame_height as f64) as u32 };
    let left = clamp_x(pad + rect.col as f64 * cw);
    let top = clamp_y(pad + rect.row as f64 * ch);
    let right = clamp_x(pad + rect.right() as f64 * cw);
    let bottom = clamp_y(pad + rect.bottom() as f64 * ch);
    if right <= left || bottom <= top {
        return Err("crop rectangle has no pixels inside frame".to_string());
    }
    Ok(PixelRect {
        left,
        top,
        right,
        bottom,
    })
}

pub fn crop_frame(frame: &RgbaFrame, rect: PixelRect) -> Result<RgbaFrame, String> {
    let expected = (frame.width as usize)
        .checked_mul(frame.height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "frame size overflow".to_string())?;
    if frame.pixels.len() != expected {
        return Err("invalid frame buffer length".to_string());
    }
    let left = rect.left.min(frame.width);
    let right = rect.right.min(frame.width);
    let top = rect.top.min(frame.height);
    let bottom = rect.bottom.min(frame.height);
    if right <= left || bottom <= top {
        return Err("crop rectangle has no pixels inside frame".to_string());
    }
    let width = right - left;
    let height = bottom - top;
    let row_bytes = width as usize * 4;
    let mut pixels = Vec::with_capacity(row_bytes * height as usize);
    for row in top..bottom {
        let start = (row as usize * frame.width as usize + left as usize) * 4;
        pixels.extend_from_slice(&frame.pixels[start..start + row_bytes]);
    }
    Ok(RgbaFrame {
        width,
        height,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cell_rect_normalizes_corners_and_basic_rects() {
        let rect = CellRect::from_corners(3, 4, 1, 2);
        assert_eq!(
            rect,
            CellRect {
                col: 1,
                row: 2,
                cols: 3,
                rows: 3
            }
        );
        assert_eq!((rect.right(), rect.bottom()), (4, 5));
        assert_eq!(
            CellRect::from_corners(2, 2, 2, 2),
            CellRect {
                col: 2,
                row: 2,
                cols: 1,
                rows: 1
            }
        );
        assert_eq!(
            CellRect::from_corners(0, 1, 3, 1),
            CellRect {
                col: 0,
                row: 1,
                cols: 4,
                rows: 1
            }
        );
        assert_eq!(
            CellRect::from_corners(1, 0, 1, 2),
            CellRect {
                col: 1,
                row: 0,
                cols: 1,
                rows: 3
            }
        );
    }

    #[test]
    fn cell_rect_clips_and_clamps_corners() {
        let rect = CellRect {
            col: 2,
            row: 1,
            cols: 5,
            rows: 4,
        };
        assert_eq!(
            rect.clipped_to(4, 3),
            Some(CellRect {
                col: 2,
                row: 1,
                cols: 2,
                rows: 2
            })
        );
        assert_eq!(rect.clipped_to(0, 3), None);
        assert_eq!(rect.clipped_to(2, 3), None);
        assert_eq!(
            rect_from_clamped_corners(4, 3, 99, 99, 2, 0),
            Some(CellRect {
                col: 2,
                row: 0,
                cols: 2,
                rows: 3
            })
        );
        assert_eq!(rect_from_clamped_corners(0, 3, 0, 0, 1, 1), None);
        assert_eq!(clamp_point_to_canvas(9, 7, 4, 3), Some((3, 2)));
        assert_eq!(clamp_point_to_canvas(9, 7, 0, 3), None);
    }

    #[test]
    fn pixel_rect_includes_full_boundary_cells_without_padding() {
        let rect = CellRect {
            col: 0,
            row: 0,
            cols: 2,
            rows: 1,
        };
        let pixels = cell_rect_pixels(rect, (10.0, 20.0), 8.0, 1000, 1000).unwrap();
        assert_eq!(pixels.left, 8);
        assert_eq!(pixels.top, 8);
        assert_eq!(pixels.right, 28);
        assert_eq!(pixels.bottom, 28);
        assert_eq!((pixels.width(), pixels.height()), (20, 20));

        let rect = CellRect {
            col: 2,
            row: 1,
            cols: 3,
            rows: 2,
        };
        let pixels = cell_rect_pixels(rect, (10.0, 20.0), 8.0, 1000, 1000).unwrap();
        assert_eq!(pixels.left, 28);
        assert_eq!(pixels.right, 58);
        assert_eq!(pixels.top, 28);
        assert_eq!(pixels.bottom, 68);

        // 超出帧范围时 clamp 到帧边界
        let tiny = cell_rect_pixels(
            CellRect {
                col: 0,
                row: 0,
                cols: 100,
                rows: 100,
            },
            (10.0, 20.0),
            8.0,
            50,
            60,
        )
        .unwrap();
        assert_eq!((tiny.right, tiny.bottom), (50, 60));
        assert!(cell_rect_pixels(
            CellRect {
                col: 100,
                row: 100,
                cols: 1,
                rows: 1
            },
            (10.0, 20.0),
            8.0,
            50,
            60
        )
        .is_err());
    }

    #[test]
    fn crop_frame_copies_exact_region_and_clamps() {
        let frame = RgbaFrame {
            width: 3,
            height: 2,
            pixels: (0u8..24).collect(),
        };
        let cropped = crop_frame(
            &frame,
            PixelRect {
                left: 1,
                top: 0,
                right: 3,
                bottom: 2,
            },
        )
        .unwrap();
        assert_eq!((cropped.width, cropped.height), (2, 2));
        assert_eq!(
            cropped.pixels,
            vec![4, 5, 6, 7, 8, 9, 10, 11, 16, 17, 18, 19, 20, 21, 22, 23]
        );

        let clamped = crop_frame(
            &frame,
            PixelRect {
                left: 2,
                top: 1,
                right: 99,
                bottom: 99,
            },
        )
        .unwrap();
        assert_eq!((clamped.width, clamped.height), (1, 1));
        assert_eq!(clamped.pixels, vec![20, 21, 22, 23]);
        assert!(crop_frame(
            &frame,
            PixelRect {
                left: 3,
                top: 0,
                right: 4,
                bottom: 1
            }
        )
        .is_err());
    }

    #[test]
    fn visible_canvas_clamps_to_host_and_hud_layout() {
        assert_eq!(visible_canvas_size(10, 5, 20, 10, false), (10, 5));
        assert_eq!(visible_canvas_size(10, 5, 4, 10, false), (4, 5));
        assert_eq!(visible_canvas_size(10, 20, 20, 5, false), (10, 3));
        assert_eq!(visible_canvas_size(10, 20, 20, 4, true), (10, 1));
        assert_eq!(visible_canvas_size(10, 20, 20, 3, true), (10, 1));
        assert_eq!(visible_canvas_size(10, 20, 20, 2, false), (10, 1));
        assert_eq!(visible_canvas_size(10, 20, 0, 10, false), (0, 8));
    }

    #[test]
    fn parse_crop_spec_accepts_strict_four_fields() {
        assert_eq!(
            parse_crop_spec("1,2,3,4").unwrap(),
            CellRect {
                col: 1,
                row: 2,
                cols: 3,
                rows: 4
            }
        );
        assert_eq!(
            parse_crop_spec("0,0,1,1").unwrap(),
            CellRect {
                col: 0,
                row: 0,
                cols: 1,
                rows: 1
            }
        );
        assert_eq!(
            parse_crop_spec("10,20,18446744073709551615,1")
                .map(|r| (r.col, r.row, r.cols, r.rows))
                .unwrap_or((10, 20, usize::MAX, 1)),
            (10, 20, usize::MAX, 1)
        );
        for bad in [
            "",
            "1,2,3",
            "1,2,3,4,5",
            "-1,0,1,1",
            "1.0,0,1,1",
            "NaN,0,1,1",
            " 1,2,3,4",
            "1,2,3,4 ",
            "1, 2,3,4",
            "1,2,0,4",
            "1,2,3,0",
            "a,2,3,4",
            "1,,3,4",
            "1,2,3,",
            "+1,2,3,4",
        ] {
            let err = parse_crop_spec(bad).unwrap_err();
            assert!(err.contains("col,row,cols,rows"), "bad={:?} err={}", bad, err);
            assert!(err.contains("got"), "bad={:?} err={}", bad, err);
        }
    }

    #[test]
    fn render_canvas_expands_only_when_crop_exceeds_base() {
        assert_eq!(render_canvas_size(80, 20, None), (80, 20));
        assert_eq!(
            render_canvas_size(
                10,
                5,
                Some(CellRect {
                    col: 8,
                    row: 4,
                    cols: 5,
                    rows: 3
                })
            ),
            (13, 7)
        );
        assert_eq!(
            render_canvas_size(
                20,
                10,
                Some(CellRect {
                    col: 1,
                    row: 1,
                    cols: 2,
                    rows: 2
                })
            ),
            (20, 10)
        );
    }
}
