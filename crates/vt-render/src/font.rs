//! 字体发现、族匹配、字符 fallback 与 swash 栅格化。

use std::collections::{HashMap, HashSet};

use fontdb::{Database, Family, Query, Stretch, Style, Weight, ID};
use swash::scale::image::{Content, Image};
use swash::scale::{Render, ScaleContext, Source, StrikeWith};
use swash::zeno::Format;
use swash::{CacheKey, FontRef};

use crate::types::RenderOptions;

/// 一个具体字面以及需要合成 bold/italic 的标志。
#[derive(Clone, Copy, Debug)]
pub(crate) struct FaceSlot {
    pub id: ID,
    pub synthetic_bold: bool,
    pub synthetic_italic: bool,
}

/// 一个字体族在 (bold, italic) 四种组合下选出的字面。
#[derive(Clone, Copy, Debug)]
pub(crate) struct FaceSet {
    slots: [[FaceSlot; 2]; 2],
}

impl FaceSet {
    fn new(slots: [[FaceSlot; 2]; 2]) -> Self {
        Self { slots }
    }

    pub fn slot(&self, bold: bool, italic: bool) -> FaceSlot {
        self.slots[bold as usize][italic as usize]
    }
}

/// 已栅格化的字形内容。
pub(crate) enum GlyphKind {
    Empty,
    /// 8-bit alpha mask。
    Mask(Vec<u8>),
    /// RGBA 彩色位图。
    Color { data: Vec<u8>, premultiplied: bool },
}

/// 带原始摆放信息的字形位图。
pub(crate) struct CachedGlyph {
    pub kind: GlyphKind,
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
}

impl CachedGlyph {
    fn empty() -> Self {
        Self {
            kind: GlyphKind::Empty,
            left: 0,
            top: 0,
            width: 0,
            height: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0 || matches!(self.kind, GlyphKind::Empty)
    }
}

/// 字形缓存键, 覆盖字体面、字符、样式、字号与 supersample。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct GlyphKey {
    pub face: ID,
    pub ch: u32,
    pub bold: bool,
    pub italic: bool,
    pub size_bits: u32,
    pub supersample: u32,
}

/// 字体库与族解析结果, 构造一次后跨帧复用。
pub(crate) struct FontLibrary {
    db: Database,
    primary: FaceSet,
    fallbacks: Vec<FaceSet>,
    face_keys: HashMap<ID, (u32, CacheKey)>,
}

impl FontLibrary {
    pub fn load(options: &RenderOptions) -> Result<Self, String> {
        if options.font_families.is_empty() {
            return Err("font_families is empty".to_string());
        }
        let mut db = Database::new();
        db.load_system_fonts();
        if db.is_empty() {
            return Err("no system fonts found".to_string());
        }

        let mut primary = None;
        for family in &options.font_families {
            if let Some(set) = resolve_family(&db, family) {
                primary = Some(set);
                break;
            }
        }
        let primary = primary.ok_or_else(|| {
            format!(
                "primary font family not found; tried: {}",
                options.font_families.join(", ")
            )
        })?;

        let mut fallbacks = Vec::new();
        for family in &options.fallback_families {
            if let Some(set) = resolve_family(&db, family) {
                fallbacks.push(set);
            }
        }

        let mut ids = HashSet::new();
        collect_ids(&primary, &mut ids);
        for set in &fallbacks {
            collect_ids(set, &mut ids);
        }
        let mut face_keys = HashMap::with_capacity(ids.len());
        for id in ids {
            if let Some(key) = db.with_face_data(id, |data, index| {
                FontRef::from_index(data, index as usize).map(|font| (font.offset, font.key))
            }) {
                if let Some(key) = key {
                    face_keys.insert(id, key);
                }
            }
        }

        Ok(Self {
            db,
            primary,
            fallbacks,
            face_keys,
        })
    }

    pub fn face_count(&self) -> usize {
        self.face_keys.len()
    }

    /// 计算主字体的 advance 与用于垂直居中的 ascent/descent。
    pub fn cell_metrics(&self, size: f32) -> Result<(f32, f32, f32), String> {
        let slot = self.primary.slot(false, false);
        let (offset, key) = self
            .face_keys
            .get(&slot.id)
            .copied()
            .ok_or_else(|| "failed to read primary font data".to_string())?;
        let metrics = self
            .db
            .with_face_data(slot.id, |data, _| {
                let font = FontRef { data, offset, key };
                let m = font.metrics(&[]).scale(size);
                let glyph_metrics = font.glyph_metrics(&[]);
                let scaled = glyph_metrics.scale(size);
                let mut advance = 0.0f32;
                for ch in ['M', '0', 'x', 'W'] {
                    let gid = font.charmap().map(ch);
                    if gid != 0 {
                        let a = scaled.advance_width(gid);
                        if a.is_finite() && a > 0.5 {
                            advance = a;
                            break;
                        }
                    }
                }
                if !(advance > 0.5) && m.average_width.is_finite() && m.average_width > 0.5 {
                    advance = m.average_width;
                }
                if !(advance > 0.5) {
                    advance = size * 0.6;
                }
                let ascent = if m.ascent.is_finite() && m.ascent > 0.0 {
                    m.ascent
                } else {
                    size * 0.8
                };
                let descent = if m.descent.is_finite() && m.descent > 0.0 {
                    m.descent
                } else {
                    size * 0.2
                };
                Some((advance, ascent, descent))
            })
            .flatten();
        metrics.ok_or_else(|| "failed to compute primary font metrics".to_string())
    }

    /// 查找能覆盖该字符的字面: 先主字体, 再按 fallback 顺序。
    pub fn resolve_char(&self, ch: char, bold: bool, italic: bool) -> Option<FaceSlot> {
        let slot = self.primary.slot(bold, italic);
        if self.covers(slot.id, ch) {
            return Some(slot);
        }
        for set in &self.fallbacks {
            let slot = set.slot(bold, italic);
            if self.covers(slot.id, ch) {
                return Some(slot);
            }
        }
        None
    }

    fn covers(&self, id: ID, ch: char) -> bool {
        self.db
            .with_face_data(id, |data, index| {
                FontRef::from_index(data, index as usize)
                    .map(|font| font.charmap().map(ch) != 0)
                    .unwrap_or(false)
            })
            .unwrap_or(false)
    }

    /// 将单个字符栅格化为位图; 缺字或数据不可读时返回空字形。
    pub fn rasterize(
        &self,
        scale_ctx: &mut ScaleContext,
        face: FaceSlot,
        ch: char,
        size: f32,
    ) -> CachedGlyph {
        let Some((offset, key)) = self.face_keys.get(&face.id).copied() else {
            return CachedGlyph::empty();
        };
        let result = self.db.with_face_data(face.id, |data, _| {
            let font = FontRef { data, offset, key };
            let glyph_id = font.charmap().map(ch);
            if glyph_id == 0 {
                return Some(CachedGlyph::empty());
            }

            let mut scaler = scale_ctx.builder(font).size(size).hint(true).build();
            let sources = [
                Source::ColorOutline(0),
                Source::ColorBitmap(StrikeWith::BestFit),
                Source::Outline,
            ];
            let mut render = Render::new(&sources);
            render.format(Format::Alpha);
            if face.synthetic_bold {
                let strength = (size * 0.035).max(0.4);
                render.embolden(strength);
            }
            if face.synthetic_italic {
                let skew = 0.2f32.tan();
                render.transform(Some(swash::zeno::Transform::new(
                    1.0, 0.0, skew, 1.0, 0.0, 0.0,
                )));
            }

            let mut image = Image::new();
            if !render.render_into(&mut scaler, glyph_id, &mut image) {
                return Some(CachedGlyph::empty());
            }
            let width = image.placement.width;
            let height = image.placement.height;
            if width == 0 || height == 0 || image.data.is_empty() {
                return Some(CachedGlyph::empty());
            }
            let left = image.placement.left;
            let top = image.placement.top;
            let premultiplied = matches!(image.source, Source::ColorOutline(_));
            let kind = match image.content {
                Content::Mask => GlyphKind::Mask(image.data),
                Content::Color => GlyphKind::Color {
                    data: image.data,
                    premultiplied,
                },
                Content::SubpixelMask => return Some(CachedGlyph::empty()),
            };
            Some(CachedGlyph {
                kind,
                left,
                top,
                width,
                height,
            })
        });
        result.flatten().unwrap_or_else(CachedGlyph::empty)
    }
}

fn collect_ids(set: &FaceSet, ids: &mut HashSet<ID>) {
    for bold in [false, true] {
        for italic in [false, true] {
            ids.insert(set.slot(bold, italic).id);
        }
    }
}

fn resolve_family(db: &Database, name: &str) -> Option<FaceSet> {
    let generic = name.eq_ignore_ascii_case("monospace");
    let family = if generic {
        Family::Monospace
    } else {
        Family::Name(name)
    };
    let families = [family];
    let regular = query_face(db, &families, false, false)?;
    let mut slots = [[regular; 2]; 2];
    for bold in [false, true] {
        for italic in [false, true] {
            let slot = query_face(db, &families, bold, italic).unwrap_or(regular);
            slots[bold as usize][italic as usize] = slot;
        }
    }
    Some(FaceSet::new(slots))
}

fn query_face(db: &Database, families: &[Family<'_>], bold: bool, italic: bool) -> Option<FaceSlot> {
    let query = Query {
        families,
        weight: if bold {
            Weight::BOLD
        } else {
            Weight::NORMAL
        },
        stretch: Stretch::Normal,
        style: if italic {
            Style::Italic
        } else {
            Style::Normal
        },
    };
    let id = db.query(&query)?;
    let info = db.face(id)?;
    let synthetic_bold = bold && info.weight.0 < 600;
    let synthetic_italic = italic && info.style == Style::Normal;
    Some(FaceSlot {
        id,
        synthetic_bold,
        synthetic_italic,
    })
}
