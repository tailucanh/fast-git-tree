//! Interface settings kept between runs (`settings.txt`, one `key=value` per line).

use crate::custom::CustomAction;
use crate::file_tree::ListMode;
use crate::layout::Sizes;
use crate::log_table::LogColumns;
use crate::theme::ThemeMode;
use git_core::{DiffFile, StatusEntry};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortMode {
    Status,
    Path,
}

impl SortMode {
    pub fn sort_status(self, entries: &mut [StatusEntry]) {
        entries.sort_by(|a, b| {
            let rank = |e: &StatusEntry| self.rank(e.kind.badge());
            rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path))
        });
    }

    pub fn sort_files(self, files: &mut [Arc<DiffFile>]) {
        files.sort_by(|a, b| {
            let rank = |f: &DiffFile| self.rank(f.kind.badge());
            rank(a)
                .cmp(&rank(b))
                .then_with(|| a.display_path.cmp(&b.display_path))
        });
    }

    fn rank(self, badge: &str) -> usize {
        match self {
            Self::Path => 0,
            // Conflicts first: they block everything else.
            Self::Status => "!MTARCD?".find(badge).unwrap_or(99),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Settings {
    pub theme: ThemeMode,
    pub list_mode: ListMode,
    pub sort: SortMode,
    /// Log of every branch, or of the current one only.
    pub all_branches: bool,
    pub show_remotes: bool,
    pub date_order: bool,
    pub branch_labels: bool,
    pub tag_labels: bool,
    pub columns: LogColumns,
    pub splits: Sizes,
    pub sidebar_width: f32,
    pub window: [f32; 2],
    pub maximized: bool,
    /// Minutes between checks of the remotes; 0: never.
    pub auto_fetch: u32,
    /// The progress sheet shows everything git prints.
    pub full_output: bool,
    /// External program that compares and merges files (`ops::TOOLS`); empty: git's setting.
    pub tool: &'static str,
    /// Programs listed in the Custom Actions menus, in order.
    pub actions: Vec<CustomAction>,
    /// Authors' pictures from gravatar.com (sends hashed e-mail addresses there).
    pub gravatar: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            list_mode: ListMode::default(),
            sort: SortMode::Status,
            all_branches: true,
            show_remotes: true,
            date_order: true,
            branch_labels: true,
            tag_labels: true,
            columns: LogColumns::default(),
            splits: Sizes::new(),
            sidebar_width: 211.0,
            window: [1360.0, 860.0],
            maximized: false,
            auto_fetch: 10,
            full_output: false,
            tool: "",
            actions: Vec::new(),
            gravatar: false,
        }
    }
}

impl Settings {
    /// Unknown keys and bad values are skipped, so a damaged file only loses those settings.
    pub fn parse(text: &str) -> Self {
        let mut s = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            let number = || value.parse::<f32>().ok().filter(|v| v.is_finite());
            let on = value == "1";
            match key {
                "theme" if value == "dark" => s.theme = ThemeMode::Dark,
                "list" if value == "flat" => s.list_mode = ListMode::Flat,
                "sort" if value == "path" => s.sort = SortMode::Path,
                "all_branches" => s.all_branches = on,
                "show_remotes" => s.show_remotes = on,
                "date_order" => s.date_order = on,
                "branch_labels" => s.branch_labels = on,
                "tag_labels" => s.tag_labels = on,
                "maximized" => s.maximized = on,
                "full_output" => s.full_output = on,
                "gravatar" => s.gravatar = on,
                "action" => s.actions.extend(CustomAction::from_line(value)),
                "tool" => {
                    let known = git_core::ops::TOOLS.iter().find(|(name, _)| *name == value);
                    s.tool = known.map_or("", |(name, _)| name);
                }
                _ => {}
            }
            let Some(n) = number() else { continue };
            match key {
                "column.graph" => s.columns.graph = Some(n.clamp(30.0, 600.0)),
                "column.date" => s.columns.date = n.clamp(40.0, 400.0),
                "column.author" => s.columns.author = n.clamp(40.0, 500.0),
                "column.commit" => s.columns.commit = n.clamp(40.0, 300.0),
                "sidebar" => s.sidebar_width = n.clamp(150.0, 600.0),
                "auto_fetch" => s.auto_fetch = n.clamp(0.0, 1_440.0) as u32,
                "window.width" => s.window[0] = n.clamp(920.0, 10_000.0),
                "window.height" => s.window[1] = n.clamp(600.0, 10_000.0),
                _ => {
                    if let Some(name) = key.strip_prefix("split.") {
                        s.splits.insert(name.to_string(), n.clamp(20.0, 10_000.0));
                    }
                }
            }
        }
        s
    }

    pub fn to_text(&self) -> String {
        let bit = |b: bool| u8::from(b).to_string();
        let mut lines = vec![
            format!(
                "theme={}",
                if self.theme == ThemeMode::Dark {
                    "dark"
                } else {
                    "light"
                }
            ),
            format!(
                "list={}",
                if self.list_mode == ListMode::Flat {
                    "flat"
                } else {
                    "tree"
                }
            ),
            format!(
                "sort={}",
                if self.sort == SortMode::Path {
                    "path"
                } else {
                    "status"
                }
            ),
            format!("all_branches={}", bit(self.all_branches)),
            format!("show_remotes={}", bit(self.show_remotes)),
            format!("date_order={}", bit(self.date_order)),
            format!("branch_labels={}", bit(self.branch_labels)),
            format!("tag_labels={}", bit(self.tag_labels)),
            format!("maximized={}", bit(self.maximized)),
            format!("full_output={}", bit(self.full_output)),
            format!("gravatar={}", bit(self.gravatar)),
            format!("auto_fetch={}", self.auto_fetch),
            format!("tool={}", self.tool),
            format!("column.date={}", self.columns.date),
            format!("column.author={}", self.columns.author),
            format!("column.commit={}", self.columns.commit),
            format!("sidebar={}", self.sidebar_width),
            format!("window.width={}", self.window[0]),
            format!("window.height={}", self.window[1]),
        ];
        if let Some(w) = self.columns.graph {
            lines.push(format!("column.graph={w}"));
        }
        lines.extend(
            self.actions
                .iter()
                .map(|a| format!("action={}", a.to_line())),
        );
        let mut splits: Vec<_> = self.splits.iter().collect();
        splits.sort_by(|a, b| a.0.cmp(b.0));
        lines.extend(splits.iter().map(|(k, v)| format!("split.{k}={v}")));
        lines.join("\n") + "\n"
    }
}

/// `%APPDATA%\FastGitTree` (or `~/.config/FastGitTree`).
pub fn config_file(name: &str) -> Option<PathBuf> {
    let base = std::env::var_os("FGT_CONFIG_DIR")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("FastGitTree")))
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config").join("FastGitTree"))
        })?;
    Some(base.join(name))
}

pub fn read_config(name: &str) -> Option<String> {
    std::fs::read_to_string(config_file(name)?).ok()
}

pub fn write_config(name: &str, text: &str) {
    let Some(file) = config_file(name) else {
        return;
    };
    if let Some(dir) = file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(file, text);
}

#[cfg(test)]
mod tests {
    use super::*;
    use git_core::FileChangeKind;

    #[test]
    fn settings_round_trip() {
        let mut s = Settings {
            theme: ThemeMode::Dark,
            list_mode: ListMode::Flat,
            sort: SortMode::Path,
            all_branches: false,
            show_remotes: false,
            maximized: true,
            auto_fetch: 0,
            full_output: true,
            gravatar: true,
            window: [1500.0, 980.0],
            ..Default::default()
        };
        s.columns.graph = Some(90.0);
        s.splits.insert("history".into(), 412.5);
        s.actions = vec![
            CustomAction {
                caption: "Show".into(),
                program: "git".into(),
                params: "show $SHA".into(),
                window: false,
            },
            CustomAction {
                caption: "Edit = open".into(),
                program: "code".into(),
                params: String::new(),
                window: true,
            },
        ];
        assert_eq!(Settings::parse(&s.to_text()), s);
    }

    #[test]
    fn damaged_settings_fall_back_to_defaults() {
        let s = Settings::parse("theme=purple\nwindow.width=NaN\ncolumn.date=-5\n???\nsidebar");
        assert_eq!(s.theme, ThemeMode::Light);
        assert_eq!(s.window, Settings::default().window);
        assert_eq!(s.columns.date, 40.0);
    }

    #[test]
    fn status_order_puts_conflicts_first_and_untracked_last() {
        let entry = |path: &str, kind| StatusEntry {
            path: path.into(),
            old_path: None,
            kind,
            staged: false,
        };
        let mut list = [
            entry("a", FileChangeKind::Untracked),
            entry("z", FileChangeKind::Modified),
            entry("b", FileChangeKind::Modified),
            entry("y", FileChangeKind::Conflicted),
        ];
        SortMode::Status.sort_status(&mut list);
        let order: String = list.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(order, "ybza");
        SortMode::Path.sort_status(&mut list);
        let order: String = list.iter().map(|e| e.path.as_str()).collect();
        assert_eq!(order, "abyz");
    }
}
