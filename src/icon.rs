//! 应用图标：由 tools/make-icon.mjs 生成，尺寸 64x64 的 RGBA 原始像素

pub const LOGO_SIZE: u32 = 64;

/// 64x64 RGBA（不含 PNG 头，直接给 egui 用）
pub const LOGO_RGBA: &[u8] = include_bytes!("../assets/logo-64.rgba");

pub fn icon_data() -> egui::IconData {
    egui::IconData {
        rgba: LOGO_RGBA.to_vec(),
        width: LOGO_SIZE,
        height: LOGO_SIZE,
    }
}
