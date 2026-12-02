//! Project file previews and explicit handoff to the operating system.

use std::{
    io::Write,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use gpui::{
    AnyElement, ClipboardItem, Context, Corner, ObjectFit, RenderImage, SharedString, Task, div,
    img, prelude::*, px,
};
use gpui_component::{
    Sizable,
    button::{Button, ButtonVariants},
    menu::{DropdownMenu, PopupMenuItem},
};
use image::ImageFormat;
use work_viewmodel::conversation::markdown::{self, MarkdownView};

use super::{Contents, Route, Shell, split_source_path};

#[path = "static_html.rs"]
mod static_html;

#[derive(Clone, Copy)]
pub(super) enum TextPreview {
    Markdown,
    Html,
}

impl TextPreview {
    pub(super) fn for_path(path: &str) -> Option<Self> {
        match extension(path)?.as_str() {
            "md" | "markdown" | "mkd" | "mdown" => Some(Self::Markdown),
            "html" | "htm" => Some(Self::Html),
            _ => None,
        }
    }
}

fn extension(path: &str) -> Option<String> {
    Some(Path::new(path).extension()?.to_str()?.to_ascii_lowercase())
}

pub(super) fn image_format(path: &str) -> Option<ImageFormat> {
    match extension(path)?.as_str() {
        "png" => Some(ImageFormat::Png),
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "gif" => Some(ImageFormat::Gif),
        "webp" => Some(ImageFormat::WebP),
        "bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

pub(crate) struct ImagePreview {
    bytes: Arc<[u8]>,
    raster: Option<Arc<RenderImage>>,
}

impl ImagePreview {
    pub(super) fn decode(bytes: Vec<u8>) -> Self {
        let raster = image::guess_format(&bytes)
            .ok()
            .and_then(|format| crate::shell::message_attachments::preview_raster(&bytes, format));
        Self {
            bytes: bytes.into(),
            raster,
        }
    }
}

pub(super) struct Preview {
    source: SharedString,
    view: Option<MarkdownView>,
    _load: Task<()>,
}

impl Shell {
    pub(in crate::shell) fn sync_file_preview(&mut self, cx: &mut Context<Self>) {
        let Some(Ok(Contents::Source(file))) = self.files.result.as_ref() else {
            return;
        };
        let Some(format) = self.text_preview_mode(&file.path) else {
            return;
        };
        let source = self
            .source_editor_text()
            .unwrap_or_else(|| file.content.clone().into());
        if self
            .files
            .preview
            .as_ref()
            .is_some_and(|preview| preview.source == source)
        {
            return;
        }
        let sequence = self.files.sequence;
        let text = source.clone();
        let work = cx.background_executor().spawn(async move {
            match format {
                TextPreview::Markdown => markdown::present(&text),
                TextPreview::Html => static_html::present(&text),
            }
        });
        self.files.preview = Some(Preview {
            source,
            view: None,
            _load: cx.spawn(async move |this, cx| {
                let view = work.await;
                let _ = this.update(cx, |shell, cx| {
                    if shell.files.sequence == sequence
                        && let Some(preview) = shell.files.preview.as_mut()
                    {
                        preview.view = Some(view);
                        cx.notify();
                    }
                });
            }),
        });
    }

    pub(super) fn text_preview_mode(&self, path: &str) -> Option<TextPreview> {
        let format = TextPreview::for_path(path)?;
        let id = self.active_document_id()?;
        (!self.files.show_source.contains(&id)).then_some(format)
    }

    pub(super) fn preview_switch(&self, path: &str, cx: &Context<Self>) -> Option<AnyElement> {
        TextPreview::for_path(path)?;
        let id = self.active_document_id()?;
        let shows_source = self.files.show_source.contains(&id);
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .children(
                    [
                        (false, self.tr("预览", "Preview")),
                        (true, self.tr("源码", "Source")),
                    ]
                    .into_iter()
                    .map(|(source, label)| {
                        let id = id.clone();
                        self.navigation_control(
                            self.button(("file-mode", usize::from(source)), label),
                            self.project_keyboard_enabled(),
                        )
                        .h(px(24.0))
                        .px(px(5.0))
                        .when(shows_source == source, |button| {
                            button.bg(self.palette.hover)
                        })
                        .on_click(cx.listener(move |shell, _, _, cx| {
                            if source {
                                shell.files.show_source.insert(id.clone());
                            } else {
                                shell.files.show_source.remove(&id);
                            }
                            cx.notify();
                        }))
                    }),
                )
                .into_any_element(),
        )
    }

    pub(super) fn text_preview(&self) -> AnyElement {
        let Some(view) = self
            .files
            .preview
            .as_ref()
            .and_then(|preview| preview.view.as_ref())
        else {
            return self.project_note(self.tr("正在生成预览…", "Preparing preview…"), false);
        };
        if view.nodes.is_empty() {
            return self.project_note(self.tr("没有可预览的内容。", "Nothing to preview."), false);
        }
        div()
            .id("project-text-preview")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .child(div().p_4().min_w_0().child(self.render_markdown(
                "project-rendered-text",
                view,
                false,
                self.project_keyboard_enabled(),
            )))
            .into_any_element()
    }

    pub(super) fn image_preview(&self, image: &ImagePreview) -> AnyElement {
        let Some(raster) = &image.raster else {
            return self.project_note(
                self.tr("无法预览此图片。", "This image could not be previewed."),
                true,
            );
        };
        div()
            .flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .items_center()
            .justify_center()
            .p_3()
            .child(
                img(raster.clone())
                    .size_full()
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    }

    pub(super) fn file_open_menu(&self, path: &str, cx: &Context<Self>) -> impl IntoElement {
        let relative = path.to_owned();
        let root = self
            .node
            .as_ref()
            .filter(|node| node.is_local())
            .and_then(|_| {
                self.project
                    .and_then(|index| self.snapshot.projects.get(index))
                    .map(|project| PathBuf::from(&project.path))
            });
        let labels = [
            self.tr("用默认应用打开", "Open in Default App"),
            self.tr("在文件管理器中显示", "Reveal in File Manager"),
            self.tr("保存副本…", "Save a Copy…"),
            self.tr("复制相对路径", "Copy Relative Path"),
            self.tr("复制源码", "Copy Source"),
        ];
        let can_copy_source = matches!(&self.files.result, Some(Ok(Contents::Source(_))));
        let can_export = root.is_none()
            && matches!(
                &self.files.result,
                Some(Ok(Contents::Source(_) | Contents::Image(_)))
            );
        let shell = cx.entity().downgrade();
        Button::new(("project-file-open-menu", self.files.sequence))
            .label(self.tr("打开方式", "Open With"))
            .tab_stop(self.project_keyboard_enabled())
            .ghost()
            .xsmall()
            .compact()
            .dropdown_menu_with_anchor(Corner::TopRight, move |menu, _, _| {
                let mut menu = menu;
                if let Some(root) = &root {
                    for (label, reveal) in [(labels[0], false), (labels[1], true)] {
                        let root = root.clone();
                        let relative = relative.clone();
                        let shell = shell.clone();
                        menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            match local_file(&root, &relative) {
                                Some(path) if reveal => cx.reveal_path(&path),
                                Some(path) => cx.open_with_system(&path),
                                None => {
                                    let _ = shell.update(cx, |shell, cx| {
                                        shell.files.open_error = Some(shell.tr("无法在本机找到此文件。", "This file could not be found on this computer.").to_owned());
                                        cx.notify();
                                    });
                                }
                            }
                        }));
                    }
                }
                if can_export {
                    let relative = relative.clone();
                    let shell = shell.clone();
                    menu = menu.item(PopupMenuItem::new(labels[2]).on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| shell.export_file_copy(&relative, cx));
                    }));
                }
                if can_copy_source {
                    let shell = shell.clone();
                    menu = menu.item(PopupMenuItem::new(labels[4]).on_click(move |_, _, cx| {
                        let _ = shell.update(cx, |shell, cx| {
                            if let Some(text) = shell.source_editor_text().or_else(|| {
                                match &shell.files.result {
                                    Some(Ok(Contents::Source(file))) => Some(file.content.clone().into()),
                                    _ => None,
                                }
                            }) {
                                cx.write_to_clipboard(ClipboardItem::new_string(text.to_string()));
                            }
                        });
                    }));
                }
                let path = relative.clone();
                menu.item(PopupMenuItem::new(labels[3]).on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(path.clone()));
                }))
            })
    }

    fn export_file_copy(&mut self, path: &str, cx: &mut Context<Self>) {
        if !matches!(self.files.route.as_ref(), Some(Route::Source(open)) if open == path) {
            return;
        }
        let bytes: Arc<[u8]> = match self.files.result.as_ref() {
            Some(Ok(Contents::Image(image))) => image.bytes.clone(),
            Some(Ok(Contents::Source(file))) => file.content.as_bytes().into(),
            _ => return,
        };
        let directory = std::env::current_dir().unwrap_or_default();
        let prompt = cx.prompt_for_new_path(&directory, Some(split_source_path(path).1));
        let sequence = self.files.sequence;
        self.files.open_error = None;
        cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            let parent = path.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
                            let mut stage = tempfile::NamedTempFile::new_in(parent)?;
                            stage.write_all(&bytes)?;
                            stage
                                .persist(&path)
                                .map(|_| ())
                                .map_err(|error| error.error)
                        })
                        .await
                }
                Ok(Ok(None)) => return,
                _ => Err(std::io::Error::other("file picker failed")),
            };
            if let Err(error) = result {
                let _ = this.update(cx, |shell, cx| {
                    if shell.files.sequence == sequence {
                        shell.files.open_error = Some(format!(
                            "{} {error}",
                            shell.tr("无法保存副本。", "Could not save a copy.")
                        ));
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }
}

fn local_file(root: &Path, relative: &str) -> Option<PathBuf> {
    let path = Path::new(relative);
    if relative.is_empty()
        || relative.contains(['\\', ':'])
        || !path
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
    {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let file = root.join(path).canonicalize().ok()?;
    (file.starts_with(&root) && file.is_file()).then_some(file)
}
