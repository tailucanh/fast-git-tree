#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod blame;
mod chrome;
mod commands;
mod custom;
mod dialogs;
mod diff_view;
mod file_tree;
mod fonts;
mod graph_painter;
mod gravatar;
mod history;
mod home;
mod icons;
mod layout;
mod log_table;
mod rebase;
#[cfg(feature = "ui-script")]
mod script;
mod settings;
mod sidebar;
mod system;
mod theme;
mod toolbar;
mod widgets;
mod working;

use app::FastGitTreeApp;
use settings::Settings;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let initial_paths: Vec<PathBuf> = std::env::args_os()
        .skip(1)
        .map(PathBuf::from)
        .filter(|p| p.exists())
        .collect();
    let settings = settings::read_config("settings.txt")
        .map_or_else(Settings::default, |text| Settings::parse(&text));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("FastGitTree")
            .with_icon(chrome::window_icon())
            // The title bar, with the menus in it, is drawn by `chrome`.
            .with_decorations(false)
            .with_inner_size(settings.window)
            .with_maximized(settings.maximized)
            .with_min_inner_size([920.0, 600.0]),
        ..Default::default()
    };

    eframe::run_native(
        "FastGitTree",
        options,
        Box::new(move |cc| Ok(Box::new(FastGitTreeApp::new(cc, settings, initial_paths)?))),
    )
}
