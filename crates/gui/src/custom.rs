//! Custom actions, as in SourceTree: programs the user lists, run on the repository with the
//! selected commits and files. In the parameters `$REPO` is the repository folder, `$SHA` the
//! selected commits and `$FILE` the selected files (relative to the repository).

use crate::commands::Cmd;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomAction {
    pub caption: String,
    /// Program or script; `$REPO` may stand for the repository folder.
    pub program: String,
    pub params: String,
    /// Run in a window of its own instead of the progress sheet.
    pub window: bool,
}

impl CustomAction {
    /// One line of `settings.txt` (after `action=`): the fields separated by tabs.
    pub fn to_line(&self) -> String {
        let clean = |s: &str| s.replace(['\t', '\n', '\r'], " ");
        format!(
            "{}\t{}\t{}\t{}",
            clean(&self.caption),
            u8::from(self.window),
            clean(&self.program),
            clean(&self.params)
        )
    }

    pub fn from_line(line: &str) -> Option<Self> {
        let mut parts = line.splitn(4, '\t');
        let action = Self {
            caption: parts.next()?.to_string(),
            window: parts.next()? == "1",
            program: parts.next()?.to_string(),
            params: parts.next().unwrap_or_default().to_string(),
        };
        action.is_complete().then_some(action)
    }

    pub fn is_complete(&self) -> bool {
        !self.caption.trim().is_empty() && !self.program.trim().is_empty()
    }

    /// The program and its arguments with the variables filled in. A parameter that is only
    /// `$SHA` or `$FILE` becomes one argument per commit or file.
    pub fn expand(&self, repo: &Path, shas: &[String], files: &[String]) -> (String, Vec<String>) {
        let repo = repo.display().to_string();
        let fill = |s: &str| {
            s.replace("$REPO", &repo)
                .replace("$SHA", &shas.join(" "))
                .replace("$FILE", &files.join(" "))
        };
        let mut args = Vec::new();
        for word in split_params(&self.params) {
            match word.as_str() {
                "$SHA" => args.extend(shas.iter().cloned()),
                "$FILE" => args.extend(files.iter().cloned()),
                _ => args.push(fill(&word)),
            }
        }
        (fill(self.program.trim()), args)
    }
}

/// Splits parameters at spaces; text in double quotes stays one parameter, without the quotes.
pub fn split_params(params: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut any = false;
    for c in params.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(word);
    }
    words
}

/// Where the captions are kept for the menus of the frame.
fn id() -> egui::Id {
    egui::Id::new("custom_actions")
}

/// Makes the actions' captions known to the menus drawn in this frame.
pub fn publish(ctx: &egui::Context, actions: &[CustomAction]) {
    let captions: Arc<Vec<String>> = Arc::new(actions.iter().map(|a| a.caption.clone()).collect());
    ctx.data_mut(|d| d.insert_temp(id(), captions));
}

/// The "Custom Actions" submenu of a context menu, when there are any; the index picked.
pub fn submenu(ui: &mut egui::Ui) -> Option<usize> {
    let captions: Arc<Vec<String>> = ui.ctx().data(|d| d.get_temp(id()))?;
    if captions.is_empty() {
        return None;
    }
    let mut picked = None;
    ui.menu_button("Custom Actions", |ui| {
        for (i, caption) in captions.iter().enumerate() {
            if ui.button(caption).clicked() {
                picked = Some(i);
                ui.close_menu();
            }
        }
    });
    picked
}

/// The same submenu for a commit's context menu.
pub fn commit_submenu(ui: &mut egui::Ui, oid: &str, cmds: &mut Vec<Cmd>) {
    let any = ui.ctx().data(|d| d.get_temp::<Arc<Vec<String>>>(id()));
    if any.is_some_and(|c| !c.is_empty()) {
        ui.separator();
    }
    if let Some(index) = submenu(ui) {
        cmds.push(Cmd::Custom {
            index,
            shas: vec![oid.to_string()],
            files: Vec::new(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn action(program: &str, params: &str) -> CustomAction {
        CustomAction {
            caption: "Run".into(),
            program: program.into(),
            params: params.into(),
            window: false,
        }
    }

    #[test]
    fn params_split_at_spaces_outside_quotes() {
        assert_eq!(
            split_params(r#"log  -1 "C:\My Repo\x" --format="%h %s" """#),
            [r"log", "-1", r"C:\My Repo\x", "--format=%h %s", ""]
        );
        assert!(split_params("   ").is_empty());
    }

    #[test]
    fn variables_are_filled_in() {
        let repo = Path::new("/work/shop api");
        let shas = ["aaa".to_string(), "bbb".to_string()];
        let files = ["src/a b.rs".to_string()];
        let a = action(
            "$REPO/tools/run.sh",
            r#"show $SHA --stat "$FILE" --dir=$REPO x$SHA"#,
        );
        let (program, args) = a.expand(repo, &shas, &files);
        assert_eq!(program, "/work/shop api/tools/run.sh");
        assert_eq!(
            args,
            [
                "show",
                "aaa",
                "bbb",
                "--stat",
                "src/a b.rs",
                "--dir=/work/shop api",
                "xaaa bbb"
            ]
        );
        // Nothing selected: a lone variable gives no argument.
        let (_, args) = action("git", "show $SHA").expand(repo, &[], &[]);
        assert_eq!(args, ["show"]);
    }

    #[test]
    fn lines_round_trip_and_bad_lines_are_dropped() {
        let a = CustomAction {
            caption: "Open in VS Code".into(),
            program: r"C:\Program Files\code.exe".into(),
            params: "$REPO\t--goto $FILE".into(),
            window: true,
        };
        let back = CustomAction::from_line(&a.to_line()).expect("parses");
        assert_eq!(back.params, "$REPO --goto $FILE");
        assert_eq!(back.program, a.program);
        assert!(back.window);
        assert_eq!(CustomAction::from_line("only a caption"), None);
        assert_eq!(CustomAction::from_line("\t0\tgit\t"), None);
    }
}
