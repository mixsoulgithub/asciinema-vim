//! 独立终端帧栅格器: 输入 cell 网格, 输出 RGBA8 帧。
//!
//! 本 crate 只依赖 `fontdb`、`swash`、`tiny-skia` 以及可选的 `image` 编码
//! helper, 不依赖终端模拟器、cast 格式或任何外部进程。

mod boxdraw;
#[cfg(feature = "encode")]
pub mod encode;
mod font;
mod renderer;
mod types;

pub use renderer::Renderer;
pub use types::{
    Attrs, CellView, Color, CursorView, Grid, RenderOptions, RgbaFrame, Rgb, Screen, Theme,
    DEFAULT_FALLBACK_FAMILIES, DEFAULT_FONT_FAMILIES,
};
