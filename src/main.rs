#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod export;
mod i18n;
mod models;
mod ocr;
mod theme;
mod updater;
mod wia;

use app::RscanApp;
use eframe::egui;
use theme::build_scanner_icon;

fn main() -> eframe::Result<()> {
    if std::env::args().any(|a| a == "--wia-probe") {
        let report = wia::run_wia2_probe_cli();
        let _ = std::fs::write(
            std::env::temp_dir().join("rscan_wia_probe.txt"),
            &report,
        );
        println!("{report}");
        return Ok(());
    }

    let viewport = egui::ViewportBuilder::default()
        .with_title("Scanner — Rscan")
        .with_inner_size([1080.0, 720.0])
        .with_min_inner_size([800.0, 540.0])
        .with_icon(build_scanner_icon());

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "Rscan",
        native_options,
        Box::new(|cc| Ok(Box::new(RscanApp::new(cc)))),
    )
}
