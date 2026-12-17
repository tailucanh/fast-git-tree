use egui::{Color32, CornerRadius, Stroke};
use git_core::FileChangeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone)]
pub struct AppPalette {
    /// Title bar and tab strip.
    pub title_bg: Color32,
    pub title_hover: Color32,
    pub tab_inactive: Color32,
    /// Toolbars, sidebar and headers.
    pub bg_panel: Color32,
    /// Lists, log and diff.
    pub bg_card: Color32,
    /// Selected file.
    pub bg_selected: Color32,
    /// Selected commit or sidebar entry.
    pub bg_strong: Color32,
    pub strong_fg: Color32,
    pub bg_hover: Color32,
    pub border: Color32,
    pub button_bg: Color32,
    pub button_border: Color32,
    pub dialog_bg: Color32,
    pub dialog_title: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    /// Line numbers, hints in empty panes.
    pub text_faint: Color32,
    pub accent: Color32,
    pub icon_blue: Color32,
    pub icon_dark: Color32,
    pub diff_add_bg: Color32,
    pub diff_add_fg: Color32,
    pub diff_del_bg: Color32,
    pub diff_del_fg: Color32,
    /// Drawn over a selected diff line (translucent).
    pub diff_selected_bg: Color32,
    pub branch_local_bg: Color32,
    pub tag_bg: Color32,
    pub lane_colors: [Color32; 8],
    pub syn_keyword: Color32,
    pub syn_type: Color32,
    pub syn_function: Color32,
    pub syn_string: Color32,
    pub syn_number: Color32,
    pub syn_comment: Color32,
    pub syn_macro: Color32,
    pub syn_variable: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

impl AppPalette {
    pub fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                title_bg: rgb(0x0f2a52),
                title_hover: rgb(0x1d3f73),
                tab_inactive: rgb(0x2a3140),
                bg_panel: rgb(0x22262e),
                bg_card: rgb(0x1a1d23),
                bg_selected: rgb(0x2b3e5c),
                bg_strong: rgb(0x1f5fa8),
                strong_fg: rgb(0xffffff),
                bg_hover: rgb(0x262b36),
                border: rgb(0x3a404c),
                button_bg: rgb(0x323843),
                button_border: rgb(0x555d6b),
                dialog_bg: rgb(0x272b34),
                dialog_title: rgb(0x4a5160),
                text_primary: rgb(0xe5e9f0),
                text_muted: rgb(0x8e98a8),
                text_faint: rgb(0x6f7887),
                accent: rgb(0x529cff),
                icon_blue: rgb(0x6cabff),
                icon_dark: rgb(0xb4bdcb),
                diff_add_bg: rgb(0x1c3628),
                diff_add_fg: rgb(0x7ee787),
                diff_del_bg: rgb(0x402026),
                diff_del_fg: rgb(0xff7b72),
                diff_selected_bg: Color32::from_rgba_premultiplied(25, 38, 70, 70),
                branch_local_bg: rgb(0x24568a),
                tag_bg: rgb(0x785820),
                lane_colors: [
                    rgb(0x58a6ff),
                    rgb(0x3fb950),
                    rgb(0xd29922),
                    rgb(0xbc8cff),
                    rgb(0xff7b72),
                    rgb(0x39c5cf),
                    rgb(0xf778ba),
                    rgb(0xffa657),
                ],
                syn_keyword: rgb(0xff7b72),
                syn_type: rgb(0xffa657),
                syn_function: rgb(0xd2a8ff),
                syn_string: rgb(0xa5d6ff),
                syn_number: rgb(0x79c0ff),
                syn_comment: rgb(0x8b949e),
                syn_macro: rgb(0x56d4dd),
                syn_variable: rgb(0xf0c878),
            },
            ThemeMode::Light => Self {
                title_bg: rgb(0x0747a6),
                title_hover: rgb(0x2a62b5),
                tab_inactive: rgb(0xe5e5e5),
                bg_panel: rgb(0xf5f5f5),
                bg_card: rgb(0xffffff),
                bg_selected: rgb(0xcbe8f6),
                bg_strong: rgb(0x3399ff),
                strong_fg: rgb(0x000000),
                bg_hover: rgb(0xe9f4fb),
                border: rgb(0xcccccc),
                button_bg: rgb(0xe5e5e5),
                button_border: rgb(0xadadad),
                dialog_bg: rgb(0xf0f0f0),
                dialog_title: rgb(0xa0a0a0),
                text_primary: rgb(0x333333),
                text_muted: rgb(0x707070),
                text_faint: rgb(0x9c9c9c),
                accent: rgb(0x0052cc),
                icon_blue: rgb(0x0052cc),
                icon_dark: rgb(0x42526e),
                diff_add_bg: rgb(0xddffdd),
                diff_add_fg: rgb(0x116329),
                diff_del_bg: rgb(0xfee8e9),
                diff_del_fg: rgb(0xa40e26),
                diff_selected_bg: Color32::from_rgba_premultiplied(9, 24, 50, 55),
                branch_local_bg: rgb(0x3572b0),
                tag_bg: rgb(0xb8780c),
                lane_colors: [
                    rgb(0x3572b0),
                    rgb(0xc0392b),
                    rgb(0x2e8b57),
                    rgb(0xd68910),
                    rgb(0x7d3c98),
                    rgb(0x148f9b),
                    rgb(0xb83b7d),
                    rgb(0x6b7a1e),
                ],
                syn_keyword: rgb(0xcf222e),
                syn_type: rgb(0x953800),
                syn_function: rgb(0x8250df),
                syn_string: rgb(0x0a7d7d),
                syn_number: rgb(0x0550ae),
                syn_comment: rgb(0x6e7781),
                syn_macro: rgb(0x116329),
                syn_variable: rgb(0x1f6f8b),
            },
        }
    }

    pub fn lane_color(&self, idx: usize) -> Color32 {
        self.lane_colors[idx % self.lane_colors.len()]
    }

    pub fn change_badge_color(&self, kind: FileChangeKind) -> Color32 {
        match kind {
            FileChangeKind::Added => rgb(0x35b37e),
            FileChangeKind::Modified => rgb(0xffab00),
            FileChangeKind::Deleted => rgb(0xde350b),
            FileChangeKind::Renamed | FileChangeKind::Copied => rgb(0x2684ff),
            FileChangeKind::TypeChange => rgb(0x8777d9),
            FileChangeKind::Conflicted => rgb(0xff5630),
            FileChangeKind::Untracked => rgb(0x6554c0),
        }
    }
}

/// Flat, square widgets in the colours of `palette`.
pub fn apply_visuals(ctx: &egui::Context, mode: ThemeMode, p: &AppPalette) {
    let mut v = match mode {
        ThemeMode::Dark => egui::Visuals::dark(),
        ThemeMode::Light => egui::Visuals::light(),
    };
    v.panel_fill = p.bg_panel;
    v.window_fill = p.bg_panel;
    v.extreme_bg_color = p.bg_card;
    v.window_corner_radius = CornerRadius::ZERO;
    v.menu_corner_radius = CornerRadius::ZERO;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.selection.bg_fill = p.bg_selected;
    v.selection.stroke = Stroke::new(1.0_f32, p.accent);
    v.hyperlink_color = p.accent;
    let states = [
        (&mut v.widgets.inactive, p.button_bg, p.button_border),
        (&mut v.widgets.hovered, p.bg_hover, p.accent),
        (&mut v.widgets.active, p.bg_selected, p.accent),
        (&mut v.widgets.open, p.bg_selected, p.accent),
    ];
    for (w, fill, border) in states {
        w.weak_bg_fill = fill;
        w.bg_fill = p.bg_card;
        w.bg_stroke = Stroke::new(1.0_f32, border);
        w.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
        w.corner_radius = CornerRadius::ZERO;
        w.expansion = 0.0;
    }
    v.widgets.noninteractive.bg_stroke.color = p.border;
    v.widgets.noninteractive.fg_stroke.color = p.text_primary;
    v.widgets.noninteractive.corner_radius = CornerRadius::ZERO;

    // Pin egui's theme to ours: with the default "follow system" preference, egui would draw
    // the system theme's panels under our palette's text colours.
    let theme = match mode {
        ThemeMode::Dark => egui::Theme::Dark,
        ThemeMode::Light => egui::Theme::Light,
    };
    ctx.set_theme(theme);
    ctx.set_visuals_of(theme, v);
    ctx.all_styles_mut(|s| {
        s.spacing.scroll = egui::style::ScrollStyle::solid();
        s.spacing.scroll.bar_width = 10.0;
        s.spacing.button_padding = egui::vec2(6.0, 2.0);
        s.spacing.interact_size.y = 21.0;
        s.spacing.icon_width = 13.0;
        s.spacing.icon_width_inner = 8.0;
    });
}
