use egui::{FontData, FontDefinitions, FontFamily};
use std::path::Path;

/// Loads a system CJK font so Chinese game titles, room names, and UI render crisply.
pub fn install_cjk_fonts(ctx: &egui::Context) {
    let candidates: &[&str] = &[
        // Windows
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        // macOS (including Sequoia 15+ where PingFang moved into AssetsV2 / Supplemental)
        "/System/Library/Fonts/PingFang.ttc",
        "/System/Library/Fonts/STHeiti Medium.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/Songti.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        // Linux
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/wqy/wqy-microhei.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    ];

    for path_str in candidates {
        let p = Path::new(path_str);
        if p.exists() {
            if let Ok(bytes) = std::fs::read(p) {
                let mut fonts = FontDefinitions::default();
                fonts.font_data.insert(
                    "system_cjk".to_owned(),
                    FontData::from_owned(bytes).into(),
                );
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(0, "system_cjk".to_owned());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push("system_cjk".to_owned());
                ctx.set_fonts(fonts);
                tracing::info!("已加载系统中文字体: {}", path_str);
                return;
            }
        }
    }
    tracing::warn!("未找到系统中文字体，界面将使用默认字体");
}
