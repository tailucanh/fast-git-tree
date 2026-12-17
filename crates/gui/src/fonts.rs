//! SourceTree-like typography: Segoe UI for the interface, Consolas for code and diffs.
//!
//! The fonts are read from the system font folder at start-up (they ship with Windows and are
//! not redistributable, so they are never bundled). Any file that is missing is skipped and
//! egui's built-in fonts stay as the fallback, so other systems keep working unchanged.

use egui::{FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::path::PathBuf;
use std::sync::Arc;

/// (font name, file, family it leads) in priority order; fallbacks come after.
const UI_FONTS: &[&str] = &["segoeui.ttf"];
const MONO_FONTS: &[&str] = &["consola.ttf"];
/// Bold interface text: headings, the HEAD commit.
const BOLD_FONTS: &[&str] = &["segoeuib.ttf"];
/// Symbols such as ● ✓ ↑ ↓ that Segoe UI and Consolas lack.
const SYMBOL_FONTS: &[&str] = &["seguisym.ttf"];

/// Bold interface font (the regular one where Segoe UI Bold is missing).
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

fn font_dir() -> Option<PathBuf> {
    let windir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot"))?;
    Some(PathBuf::from(windir).join("Fonts"))
}

/// Loads `files` from `dir` into `defs` and returns the names that loaded.
fn load(defs: &mut FontDefinitions, dir: &std::path::Path, files: &[&str]) -> Vec<String> {
    let mut names = Vec::new();
    for file in files {
        if let Ok(bytes) = std::fs::read(dir.join(file)) {
            let name = (*file).to_string();
            defs.font_data
                .insert(name.clone(), Arc::new(FontData::from_owned(bytes)));
            names.push(name);
        }
    }
    names
}

pub fn install(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let mut bold = Vec::new();
    if let Some(dir) = font_dir() {
        let ui = load(&mut defs, &dir, UI_FONTS);
        let mono = load(&mut defs, &dir, MONO_FONTS);
        let symbols = load(&mut defs, &dir, SYMBOL_FONTS);
        bold = load(&mut defs, &dir, BOLD_FONTS);

        if let Some(list) = defs.families.get_mut(&FontFamily::Proportional) {
            // System fonts first, egui's own (with its emoji/icon coverage) after them.
            let rest: Vec<String> = std::mem::take(list);
            list.extend(ui.iter().cloned());
            list.extend(symbols.iter().cloned());
            list.extend(rest);
        }
        if let Some(list) = defs.families.get_mut(&FontFamily::Monospace) {
            let rest: Vec<String> = std::mem::take(list);
            list.extend(mono.iter().cloned());
            // Box-drawing and other symbols, then Segoe UI for scripts Consolas lacks.
            list.extend(symbols.iter().cloned());
            list.extend(ui.iter().cloned());
            list.extend(rest);
        }
    }
    if let Some(regular) = defs.families.get(&FontFamily::Proportional) {
        bold.extend(regular.iter().cloned());
    }
    defs.families.insert(FontFamily::Name("bold".into()), bold);
    ctx.set_fonts(defs);

    ctx.all_styles_mut(|style| {
        use FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Body, FontId::new(12.0, Proportional)),
            (TextStyle::Button, FontId::new(12.0, Proportional)),
            (TextStyle::Heading, FontId::new(17.0, Proportional)),
            (TextStyle::Monospace, FontId::new(12.0, Monospace)),
        ]
        .into();
    });
}
