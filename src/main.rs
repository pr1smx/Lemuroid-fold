#![cfg_attr(all(target_os = "windows", not(test)), windows_subsystem = "windows")]

mod app;
mod audio;
mod cheat;
mod config;
mod input;
mod libretro;
mod log_panel;
mod net;
mod video;

use app::LanRetroApp;
use log_panel::{BufferMakeWriter, LogBuffer};
use tracing_subscriber::EnvFilter;

fn main() -> eframe::Result<()> {
    let log_buf = LogBuffer::global();
    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_writer(BufferMakeWriter::new(log_buf))
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    tracing::info!("LanRetro 启动中...");

    let icon_rgba = include_bytes!("../assets/icon_64.rgba").to_vec();
    let app_icon = std::sync::Arc::new(egui::IconData {
        rgba: icon_rgba,
        width: 64,
        height: 64,
    });

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("LanRetro — 局域网全平台街机对战模拟器")
            .with_icon(app_icon)
            .with_inner_size([1160.0, 740.0])
            .with_min_inner_size([860.0, 560.0]),
        ..Default::default()
    };

    eframe::run_native(
        "LanRetro",
        native_options,
        Box::new(|cc| Ok(Box::new(LanRetroApp::new(cc)))),
    )
}
