#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod diff_view;
mod file_tree;
mod fonts;
mod graph_painter;
mod home;
mod layout;
mod theme;

use app::FastGitTreeApp;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let initial_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FastGitTree — High-Speed Rust Git Client")
            .with_inner_size([1360.0, 860.0])
            .with_min_inner_size([920.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "FastGitTree",
        options,
        Box::new(move |cc| Ok(Box::new(FastGitTreeApp::new(cc, initial_paths)?))),
    )
}
