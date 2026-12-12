use egui::Color32;
use git_core::FileChangeKind;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeMode {
    Dark,
    Light,
}

#[derive(Debug, Clone)]
pub struct AppPalette {
    pub bg_panel: Color32,
    pub bg_card: Color32,
    pub bg_selected: Color32,
    pub bg_hover: Color32,
    pub border: Color32,
    pub text_primary: Color32,
    pub text_muted: Color32,
    pub accent: Color32,
    pub diff_add_bg: Color32,
    pub diff_add_fg: Color32,
    pub diff_del_bg: Color32,
    pub diff_del_fg: Color32,
    pub diff_hunk_bg: Color32,
    /// Drawn over a selected diff line (translucent).
    pub diff_selected_bg: Color32,
    pub diff_hunk_fg: Color32,
    pub branch_local_bg: Color32,
    pub branch_remote_bg: Color32,
    pub tag_bg: Color32,
    pub head_bg: Color32,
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

impl AppPalette {
    pub fn from_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Dark => Self {
                bg_panel: Color32::from_rgb(24, 27, 34),
                bg_card: Color32::from_rgb(31, 35, 44),
                bg_selected: Color32::from_rgb(43, 62, 92),
                bg_hover: Color32::from_rgb(38, 43, 54),
                border: Color32::from_rgb(52, 58, 70),
                text_primary: Color32::from_rgb(229, 233, 240),
                text_muted: Color32::from_rgb(142, 152, 168),
                accent: Color32::from_rgb(82, 156, 255),
                diff_add_bg: Color32::from_rgb(28, 54, 40),
                diff_add_fg: Color32::from_rgb(126, 231, 135),
                diff_del_bg: Color32::from_rgb(64, 32, 38),
                diff_del_fg: Color32::from_rgb(255, 123, 114),
                diff_hunk_bg: Color32::from_rgb(34, 45, 64),
                diff_selected_bg: Color32::from_rgba_unmultiplied(90, 140, 255, 70),
                diff_hunk_fg: Color32::from_rgb(121, 192, 255),
                branch_local_bg: Color32::from_rgb(36, 86, 138),
                branch_remote_bg: Color32::from_rgb(76, 62, 126),
                tag_bg: Color32::from_rgb(120, 88, 32),
                head_bg: Color32::from_rgb(38, 125, 78),
                lane_colors: [
                    Color32::from_rgb(88, 166, 255),
                    Color32::from_rgb(63, 185, 80),
                    Color32::from_rgb(210, 153, 34),
                    Color32::from_rgb(188, 140, 255),
                    Color32::from_rgb(255, 123, 114),
                    Color32::from_rgb(57, 197, 207),
                    Color32::from_rgb(247, 120, 186),
                    Color32::from_rgb(255, 166, 87),
                ],
                syn_keyword: Color32::from_rgb(255, 123, 114),
                syn_type: Color32::from_rgb(255, 166, 87),
                syn_function: Color32::from_rgb(210, 168, 255),
                syn_string: Color32::from_rgb(165, 214, 255),
                syn_number: Color32::from_rgb(121, 192, 255),
                syn_comment: Color32::from_rgb(139, 148, 158),
                syn_macro: Color32::from_rgb(86, 212, 221),
                syn_variable: Color32::from_rgb(240, 200, 120),
            },
            ThemeMode::Light => Self {
                bg_panel: Color32::from_rgb(245, 247, 250),
                bg_card: Color32::from_rgb(255, 255, 255),
                bg_selected: Color32::from_rgb(214, 231, 252),
                bg_hover: Color32::from_rgb(235, 240, 247),
                border: Color32::from_rgb(212, 218, 226),
                text_primary: Color32::from_rgb(30, 36, 46),
                text_muted: Color32::from_rgb(100, 110, 125),
                accent: Color32::from_rgb(28, 108, 224),
                diff_add_bg: Color32::from_rgb(224, 248, 229),
                diff_add_fg: Color32::from_rgb(17, 99, 41),
                diff_del_bg: Color32::from_rgb(255, 232, 232),
                diff_del_fg: Color32::from_rgb(164, 14, 38),
                diff_hunk_bg: Color32::from_rgb(228, 239, 255),
                diff_selected_bg: Color32::from_rgba_unmultiplied(40, 110, 230, 55),
                diff_hunk_fg: Color32::from_rgb(9, 86, 180),
                branch_local_bg: Color32::from_rgb(28, 108, 224),
                branch_remote_bg: Color32::from_rgb(112, 72, 188),
                tag_bg: Color32::from_rgb(184, 120, 12),
                head_bg: Color32::from_rgb(26, 127, 55),
                lane_colors: [
                    Color32::from_rgb(9, 105, 218),
                    Color32::from_rgb(26, 127, 55),
                    Color32::from_rgb(191, 135, 0),
                    Color32::from_rgb(130, 80, 223),
                    Color32::from_rgb(207, 34, 46),
                    Color32::from_rgb(14, 138, 152),
                    Color32::from_rgb(191, 57, 137),
                    Color32::from_rgb(212, 92, 18),
                ],
                syn_keyword: Color32::from_rgb(207, 34, 46),
                syn_type: Color32::from_rgb(149, 56, 0),
                syn_function: Color32::from_rgb(130, 80, 223),
                syn_string: Color32::from_rgb(10, 48, 105),
                syn_number: Color32::from_rgb(5, 80, 174),
                syn_comment: Color32::from_rgb(110, 119, 129),
                syn_macro: Color32::from_rgb(17, 99, 41),
                syn_variable: Color32::from_rgb(31, 111, 139),
            },
        }
    }

    pub fn lane_color(&self, idx: usize) -> Color32 {
        self.lane_colors[idx % self.lane_colors.len()]
    }

    pub fn change_badge_color(&self, kind: FileChangeKind) -> Color32 {
        match kind {
            FileChangeKind::Added => Color32::from_rgb(63, 185, 80),
            FileChangeKind::Modified => Color32::from_rgb(210, 153, 34),
            FileChangeKind::Deleted => Color32::from_rgb(248, 81, 73),
            FileChangeKind::Renamed | FileChangeKind::Copied => Color32::from_rgb(88, 166, 255),
            FileChangeKind::TypeChange => Color32::from_rgb(188, 140, 255),
            FileChangeKind::Conflicted => Color32::from_rgb(255, 80, 80),
            FileChangeKind::Untracked => Color32::from_rgb(142, 152, 168),
        }
    }
}
