//! SourceTree's typography, from the fonts that ship with Windows.
//!
//! SourceTree has no font of its own. It draws Segoe UI, Verdana (commit details) and Consolas
//! (diffs) with the hinted ClearType of WPF, so `vendor/epaint` does the same through DirectWrite.
//! A name that ends in `#ideal` asks it for exact widths instead of whole pixels, which SourceTree
//! uses for headings, labels and code.
//!
//! The fonts are read from the system font folder at start-up; they are not redistributable, so
//! they are never bundled. A missing one is skipped and egui's built-in fonts stay as the
//! fallback, so other systems keep working.

use crate::theme::AppPalette;
use egui::epaint::{TextureAtlas, mutex::Mutex};
use egui::{Color32, FontData, FontDefinitions, FontFamily, FontId, TextStyle};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const UI: &str = "segoeui.ttf";
/// The families besides egui's two, each with the file it leads with.
const FAMILIES: [(&str, &str); 6] = [
    ("bold", "segoeuib.ttf"),
    ("heading", "seguisb.ttf#ideal"),
    ("label", "segoeui.ttf#ideal"),
    ("bold-label", "segoeuib.ttf#ideal"),
    ("details", "verdana.ttf"),
    ("details-bold", "verdanab.ttf"),
];
const MONO: &str = "consola.ttf#ideal";
/// Symbols such as ● ✓ ↑ ↓ that Segoe UI and Consolas lack.
const SYMBOLS: &str = "seguisym.ttf";
/// Chinese with Japanese, and Korean. They are large, so they come after the first frame.
const EAST_ASIAN: [&str; 2] = ["msyh.ttc", "malgun.ttf"];

fn named(family: &'static str, size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(family.into()))
}

/// Bold interface text: the HEAD commit, uncommitted changes.
pub fn bold(size: f32) -> FontId {
    named("bold", size)
}

/// Section titles of the sidebar.
pub fn heading() -> FontId {
    named("heading", 12.5)
}

/// Branch and tag labels in the log.
pub fn label() -> FontId {
    named("label", 11.0)
}

/// The checked-out branch in the sidebar.
pub fn bold_label() -> FontId {
    named("bold-label", 12.0)
}

/// Commit details.
pub fn details() -> FontId {
    named("details", 11.0)
}

pub fn details_bold() -> FontId {
    named("details-bold", 11.0)
}

/// Code in diffs and blame, output of git.
pub fn code() -> FontId {
    FontId::monospace(11.0)
}

/// What a kept galley depends on: the colours, and the texture that its glyphs are in (a new one
/// after the fonts or the scale of the screen changed).
pub struct GalleyKey {
    background: Color32,
    atlas: Arc<Mutex<TextureAtlas>>,
}

impl GalleyKey {
    pub fn new(ui: &egui::Ui, p: &AppPalette) -> Self {
        Self {
            background: p.bg_panel,
            atlas: ui.fonts(egui::text::Fonts::texture_atlas),
        }
    }
}

impl PartialEq for GalleyKey {
    fn eq(&self, other: &Self) -> bool {
        self.background == other.background && Arc::ptr_eq(&self.atlas, &other.atlas)
    }
}

fn font_dir() -> Option<PathBuf> {
    let windir = std::env::var_os("WINDIR").or_else(|| std::env::var_os("SystemRoot"))?;
    Some(PathBuf::from(windir).join("Fonts"))
}

/// Loads the font `name` (a file name, perhaps with `#ideal`) unless it is there already.
fn load(defs: &mut FontDefinitions, dir: &Path, name: &str) -> bool {
    if defs.font_data.contains_key(name) {
        return true;
    }
    let file = |name: &str| name.trim_end_matches("#ideal").to_string();
    let same = |(other, _): &(&String, &Arc<FontData>)| file(other) == file(name);
    let data = if let Some((_, loaded)) = defs.font_data.iter().find(same) {
        FontData::clone(loaded)
    } else if let Ok(bytes) = std::fs::read(dir.join(file(name))) {
        // In use until the program ends; egui would copy bytes that it owns.
        FontData::from_static(bytes.leak())
    } else {
        return false;
    };
    defs.font_data.insert(name.to_string(), Arc::new(data));
    true
}

pub fn install(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let dir = font_dir().unwrap_or_default();
    // The first font of a family, Segoe UI for what it lacks, symbols, then egui's own.
    let family = |defs: &mut FontDefinitions, first: &str, rest: &[String]| {
        let mut names: Vec<String> = [first, UI, SYMBOLS]
            .into_iter()
            .filter(|name| load(defs, &dir, name))
            .map(str::to_string)
            .collect();
        names.dedup();
        names.extend_from_slice(rest);
        names
    };
    for (key, first) in [
        (FontFamily::Proportional, UI),
        (FontFamily::Monospace, MONO),
    ] {
        let builtin = defs.families.get(&key).cloned().unwrap_or_default();
        let names = family(&mut defs, first, &builtin);
        defs.families.insert(key, names);
    }
    let builtin = defs.families.get(&FontFamily::Proportional).cloned();
    let builtin = builtin.unwrap_or_default();
    for (name, first) in FAMILIES {
        let names = family(&mut defs, first, &builtin);
        defs.families.insert(FontFamily::Name(name.into()), names);
    }
    ctx.set_fonts(defs.clone());
    let late = ctx.clone();
    std::thread::spawn(move || {
        for name in EAST_ASIAN {
            if load(&mut defs, &dir, name) {
                for names in defs.families.values_mut() {
                    names.push(name.to_string());
                }
            }
        }
        late.set_fonts(defs);
        late.request_repaint();
    });

    ctx.all_styles_mut(|style| {
        use FontFamily::{Monospace, Proportional};
        style.text_styles = [
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Body, FontId::new(12.0, Proportional)),
            (TextStyle::Button, FontId::new(12.0, Proportional)),
            (TextStyle::Heading, FontId::new(17.0, Proportional)),
            (TextStyle::Monospace, FontId::new(11.0, Monospace)),
        ]
        .into();
    });
}
