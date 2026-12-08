//! File locations presented by tool cards. Open project files through the node.

use gpui::{Context, Div, Stateful, div, prelude::*, px};
use serde_json::Value;
use work_viewmodel::conversation::tool_display;

use super::Shell;
use crate::icons::icon;

pub(super) enum CapturedFile {
    Text(String),
    Image { mime: String, data: String },
}

pub(super) struct FileLocation {
    pub(super) path: String,
    pub(super) line: Option<u32>,
}

impl FileLocation {
    pub(super) fn from_call(name: &str, arguments: &str) -> Option<Self> {
        let read = tool_display::is_read(name);
        if !read && !tool_display::is_file_change(name) {
            return None;
        }
        let value: Value = serde_json::from_str(arguments).ok()?;
        let path = ["path", "filePath", "file_path", "file"]
            .into_iter()
            .find_map(|key| value[key].as_str().filter(|path| !path.is_empty()))?;
        let line = read
            .then(|| {
                ["offset", "start_line", "startLine"]
                    .into_iter()
                    .find_map(|key| line_number(&value[key]))
            })
            .flatten();
        Some(Self {
            path: path.to_owned(),
            line,
        })
    }
}

fn line_number(value: &Value) -> Option<u32> {
    u32::try_from(value.as_u64()?).ok().filter(|line| *line > 0)
}

fn project_path(path: &str, root: &str) -> Option<String> {
    let path = path.strip_prefix('@').unwrap_or(path);
    if path.contains(char::is_control) || path.starts_with('~') || path.is_empty() {
        return None;
    }
    let windows = root.as_bytes().get(1) == Some(&b':') || root.starts_with("\\\\");
    let path = if windows {
        path.replace('\\', "/")
    } else {
        path.to_owned()
    };
    let root = if windows {
        root.replace('\\', "/")
    } else {
        root.to_owned()
    };
    let relative = if path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') {
        if root.is_empty() {
            return None;
        }
        let prefix = format!("{}/", root.trim_end_matches('/'));
        if windows
            && path
                .get(..prefix.len())
                .is_some_and(|part| part.eq_ignore_ascii_case(&prefix))
        {
            &path[prefix.len()..]
        } else {
            path.strip_prefix(&prefix)?
        }
    } else {
        &path
    };
    let mut parts = Vec::new();
    for part in relative.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                parts.pop()?;
            }
            part if part.contains([':', '\\']) => return None,
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn grep_location(line: &str) -> Option<FileLocation> {
    let (position, _) = line.split_once(": ")?;
    let (path, line) = position.rsplit_once(':')?;
    let line = line.parse::<u32>().ok().filter(|line| *line > 0)?;
    Some(FileLocation {
        path: path.to_owned(),
        line: Some(line),
    })
}

impl Shell {
    pub(super) fn tool_file_button(
        &self,
        id: impl Into<gpui::ElementId>,
        location: &FileLocation,
        capture: impl FnOnce() -> Option<CapturedFile>,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let project = self
            .project
            .and_then(|index| self.snapshot.projects.get(index))
            .filter(|project| {
                !project.removed
                    && self.node.is_some()
                    && self
                        .session
                        .and_then(|index| self.snapshot.sessions.get(index))
                        .is_some_and(|session| session.project_id == project.id)
            });
        let source = project.and_then(|project| {
            project_path(&location.path, &project.path).map(|path| (project.id.clone(), path))
        });
        let captured = source.is_none().then(capture).flatten();
        if source.is_none() && captured.is_none() {
            return None;
        }
        let location_label = location.line.map_or_else(
            || location.path.clone(),
            |line| format!("{}:{line}", location.path),
        );
        let label = if source.is_some() {
            self.tr("在文件面板中打开", "Open in Files")
        } else {
            self.tr("查看当时的读取结果", "View captured read output")
        };
        let tooltip = format!("{label} · {location_label}");
        let session = self.session;
        let line = location.line;
        let palette = self.palette;
        Some(
            self.navigation_tooltip(
                self.button(id, "")
                    .h(px(24.0))
                    .max_w_full()
                    .min_w_0()
                    .px_1()
                    .gap_1()
                    .justify_start()
                    .tab_index(0)
                    .tab_stop(self.navigation_keyboard_enabled() && self.overlay.is_none())
                    .focus(|style| style.bg(palette.hover))
                    .child(
                        self.text(location_label.clone(), 12.0, palette.info)
                            .font_family(super::rich_text::CODE_FONT)
                            .min_w_0()
                            .line_clamp(1)
                            .truncate(),
                    )
                    .child(icon("arrow-up-right", 11.0, palette.info).flex_none())
                    .on_click(cx.listener(move |shell, _, window, cx| {
                        cx.stop_propagation();
                        if shell.session != session {
                            return;
                        }
                        if let Some((project, path)) = &source {
                            shell.open_tool_source(project, path, line, window, cx);
                        } else {
                            match &captured {
                                Some(CapturedFile::Text(text)) => {
                                    shell.preview_tool_text(&location_label, text, cx);
                                }
                                Some(CapturedFile::Image { mime, data }) => {
                                    Shell::preview_encoded_image(
                                        location_label.clone(),
                                        mime,
                                        data.clone(),
                                        move |shell| shell.session == session,
                                        cx,
                                    );
                                }
                                None => (),
                            }
                        }
                    })),
                tooltip,
            ),
        )
    }

    pub(super) fn grep_file_links(
        &self,
        name: &str,
        arguments: &str,
        output: &str,
        cx: &Context<Self>,
    ) -> Option<Div> {
        if !matches!(name, "grep" | "functions.grep") {
            return None;
        }
        let args: Value = serde_json::from_str(arguments).ok()?;
        if !matches!(args["path"].as_str(), None | Some("" | "." | "./")) {
            return None;
        }
        let links: Vec<_> = output
            .lines()
            .take(100)
            .filter_map(grep_location)
            .take(12)
            .enumerate()
            .filter_map(|(index, file)| {
                self.tool_file_button(("grep-file", index), &file, || None, cx)
            })
            .collect();
        (!links.is_empty()).then(|| div().flex().flex_wrap().gap_1().children(links))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tool_paths_preserve_spaces_and_resolve_only_inside_the_project() {
        let read = FileLocation::from_call(
            "functions.read",
            r#"{"path":"src/file  name.rs","offset":17}"#,
        )
        .unwrap();
        assert_eq!(read.line, Some(17));
        assert_eq!(
            project_path(&read.path, "/work/repo").as_deref(),
            Some("src/file  name.rs")
        );
        assert_eq!(
            project_path("@./src/../README.md", "/work/repo").as_deref(),
            Some("README.md")
        );
        assert_eq!(
            project_path("/work/repo/src/main.rs", "/work/repo").as_deref(),
            Some("src/main.rs")
        );
        assert_eq!(
            project_path(r"c:\Repo\src\main.rs", r"C:\repo").as_deref(),
            Some("src/main.rs")
        );
        for path in [
            "../other.txt",
            "/work/repo-other/README.md",
            "file:///some/file",
            "~/notes",
            "/work/repo",
        ] {
            assert!(project_path(path, "/work/repo").is_none(), "{path}");
        }
        assert!(FileLocation::from_call("bash", r#"{"path":"file"}"#).is_none());
        assert_eq!(
            grep_location("src/main.rs:31: match: text").unwrap().line,
            Some(31)
        );
        assert!(grep_location("src/main.rs-30- context").is_none());
    }
}
