//! Content blocks and explicit attachment links in the native transcript.

use std::{
    io::{Cursor, Read, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use base64::{Engine, engine::general_purpose::STANDARD};
use gpui::{
    App, Bounds, Context, Div, FocusHandle, FontWeight, Global, ObjectFit, Render, RenderImage,
    RenderOnce, SharedString, Task, TitlebarOptions, Window, WindowBounds, WindowOptions, div, img,
    prelude::*, px, size,
};
use image::{ImageDecoder, ImageFormat, ImageReader};
use rpi_extcore::prompt::PromptBlock;
use serde_json::Value;
use work_viewmodel::conversation::{
    markdown::{self, Node},
    transcript_view::ContentRef,
};

use super::{
    Shell,
    attachments::{Attachment, project_attachment},
    file_format::FileFormat,
};
use crate::{icons::icon, theme::Palette};

const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;
const MAX_FILE_BYTES: usize = 24 * 1024 * 1024;
const MAX_TEXT_PREVIEW: usize = 32 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Image,
    Video,
    Audio,
    File(FileFormat),
}

impl Kind {
    fn label(self, name: &str) -> &'static str {
        match self {
            Self::Image => "图片",
            Self::Video => "视频",
            Self::Audio => "音频",
            Self::File(format) => format.label(name),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Image => "image",
            Self::Video => "play",
            Self::Audio => "headphones",
            Self::File(format) => format.icon(),
        }
    }

    fn accent(self, palette: Palette) -> Option<gpui::Hsla> {
        match self {
            Self::File(format) => format.accent(palette),
            _ => None,
        }
    }

    fn open_label(self) -> &'static str {
        match self {
            Self::Image => "打开图片",
            Self::Video => "播放视频",
            Self::Audio => "播放音频",
            Self::File(_) => "打开文件",
        }
    }
}

fn block_kind(value: &Value) -> Option<Kind> {
    match value.get("type")?.as_str()? {
        "image" => Some(Kind::Image),
        "video" => Some(Kind::Video),
        "audio" => Some(Kind::Audio),
        "file" | "attachment" => Some(match value["mimeType"].as_str() {
            Some(mime) if mime.starts_with("video/") => Kind::Video,
            Some(mime) if mime.starts_with("audio/") => Kind::Audio,
            Some(mime) if mime.starts_with("image/") => Kind::Image,
            _ => Kind::File(FileFormat::detect(
                value["name"]
                    .as_str()
                    .or_else(|| value["filename"].as_str())
                    .unwrap_or_default(),
                value["mimeType"].as_str().unwrap_or_default(),
            )),
        }),
        _ => None,
    }
}

fn legacy_text_file(value: &Value) -> Option<(&str, &str)> {
    // This is the exact standalone text block written by the native picker.
    if value["type"] != "text" {
        return None;
    }
    let (name, text) = value["text"]
        .as_str()?
        .strip_prefix("\n\n附件 · ")?
        .split_once('\n')?;
    (!name.trim().is_empty()).then_some((name, text))
}

fn project_file_block(value: &Value) -> Option<(&str, &str)> {
    if value["type"] != "text" {
        return None;
    }
    project_attachment(value["text"].as_str()?)
}

pub(super) fn claims(value: &Value, role: &str) -> bool {
    block_kind(value).is_some()
        || (role == "user"
            && (legacy_text_file(value).is_some() || project_file_block(value).is_some()))
}

pub(super) fn draft_attachment(value: &Value) -> Option<Attachment> {
    if let Some((filename, _)) = project_file_block(value).or_else(|| legacy_text_file(value)) {
        return Some(Attachment::inline(
            filename.into(),
            PromptBlock::Text {
                text: value["text"].as_str()?.into(),
            },
        ));
    }
    if block_kind(value) != Some(Kind::Image) {
        return None;
    }
    let mime_type = value["mimeType"]
        .as_str()
        .or_else(|| value["mediaType"].as_str())?;
    let data = value["data"].as_str()?;
    let filename = value["name"]
        .as_str()
        .or_else(|| value["filename"].as_str())
        .map(name)
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "图片".into());
    Some(Attachment::inline(
        filename,
        PromptBlock::Image {
            data: data.into(),
            mime_type: mime_type.into(),
        },
    ))
}

#[derive(Clone)]
enum Block {
    History {
        history: Arc<Vec<Value>>,
        reference: ContentRef,
    },
    Inline(Arc<Value>),
}

impl Block {
    fn value(&self) -> Option<&Value> {
        match self {
            Self::History { history, reference } => reference.get(history),
            Self::Inline(value) => Some(value),
        }
    }

    fn encoded(&self) -> Option<&str> {
        self.value()?.get("data")?.as_str()
    }

    fn text(&self) -> Option<&str> {
        let value = self.value()?;
        legacy_text_file(value)
            .map(|(_, text)| text)
            .or_else(|| value["text"].as_str())
    }
}

fn name(raw: &str) -> String {
    raw.rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, ':' | '<' | '>' | '"' | '|' | '?' | '*') {
                ' '
            } else {
                ch
            }
        })
        .take(160)
        .collect::<String>()
        .trim_matches([' ', '.'])
        .to_owned()
}

pub(super) fn image_format(mime: &str) -> Option<ImageFormat> {
    match mime {
        "image/png" => Some(ImageFormat::Png),
        "image/jpeg" => Some(ImageFormat::Jpeg),
        "image/gif" => Some(ImageFormat::Gif),
        "image/webp" => Some(ImageFormat::WebP),
        _ => None,
    }
}

fn playback_extension(kind: Kind, mime: &str) -> Option<&'static str> {
    let mime = mime.split(';').next()?.trim();
    match (kind, mime) {
        (Kind::Video, "video/mp4") => Some("mp4"),
        (Kind::Video, "video/webm") => Some("webm"),
        (Kind::Video, "video/quicktime") => Some("mov"),
        (Kind::Video, "video/ogg") => Some("ogv"),
        (Kind::Audio, "audio/mpeg" | "audio/mp3") => Some("mp3"),
        (Kind::Audio, "audio/wav" | "audio/wave" | "audio/x-wav" | "audio/vnd.wave") => Some("wav"),
        (Kind::Audio, "audio/mp4" | "audio/m4a" | "audio/x-m4a") => Some("m4a"),
        (Kind::Audio, "audio/aac" | "audio/aacp") => Some("aac"),
        (Kind::Audio, "audio/ogg") => Some("ogg"),
        (Kind::Audio, "audio/opus") => Some("opus"),
        (Kind::Audio, "audio/flac" | "audio/x-flac") => Some("flac"),
        (Kind::Audio, "audio/webm") => Some("webm"),
        _ => None,
    }
}

fn system_preview_extension(name: &str, mime: &str, kind: Kind) -> Option<String> {
    if let Some(extension) = playback_extension(kind, mime) {
        return Some(extension.into());
    }
    if mime == "application/pdf" {
        return Some("pdf".into());
    }
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    matches!(
        extension.as_str(),
        "pdf"
            | "xls"
            | "xlsx"
            | "doc"
            | "docx"
            | "ppt"
            | "pptx"
            | "rtf"
            | "odt"
            | "ods"
            | "odp"
            | "numbers"
            | "pages"
            | "key"
            | "mp4"
            | "webm"
            | "mov"
            | "ogv"
            | "m4v"
            | "mp3"
            | "wav"
            | "m4a"
            | "aac"
            | "ogg"
            | "oga"
            | "opus"
            | "flac"
    )
    .then_some(extension)
}

fn decode(data: &str, limit: usize) -> Option<Vec<u8>> {
    if data.is_empty() || data.len() > limit.div_ceil(3) * 4 {
        return None;
    }
    let bytes = STANDARD.decode(data).ok()?;
    (bytes.len() <= limit).then_some(bytes)
}

fn raster(encoded: &str, format: ImageFormat) -> Option<Arc<RenderImage>> {
    let bytes = decode(encoded, MAX_IMAGE_BYTES)?;
    if image::guess_format(&bytes).ok()? != format {
        return None;
    }
    preview_raster(&bytes, format)
}

pub(super) fn preview_raster(bytes: &[u8], format: ImageFormat) -> Option<Arc<RenderImage>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(96 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_000_000 {
        return None;
    }
    let mut pixels = image::DynamicImage::from_decoder(decoder)
        .ok()?
        .into_rgba8();
    if width > 1280 || height > 1280 {
        pixels = image::DynamicImage::ImageRgba8(pixels)
            .thumbnail(1280, 1280)
            .into_rgba8();
    }
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Some(Arc::new(RenderImage::new([image::Frame::new(pixels)])))
}

struct ImageLoad {
    encoded: Arc<str>,
    format: ImageFormat,
    result: Option<Option<Arc<RenderImage>>>,
    _task: Task<()>,
}

impl ImageLoad {
    fn new(encoded: &str, format: ImageFormat, cx: &mut Context<Self>) -> Self {
        let encoded: Arc<str> = encoded.into();
        let input = encoded.clone();
        let decode = cx.background_spawn(async move { raster(&input, format) });
        let task = cx.spawn(async move |this, cx| {
            let result = decode.await;
            let _ = this.update(cx, |state, cx| {
                state.result = Some(result);
                cx.notify();
            });
        });
        Self {
            encoded,
            format,
            result: None,
            _task: task,
        }
    }
}

#[derive(Default)]
struct FileState {
    opening: bool,
    saving: bool,
    status: Option<&'static str>,
}

#[derive(Default)]
struct PreviewFiles(Vec<tempfile::TempPath>);
impl Global for PreviewFiles {}

enum PreviewContent {
    Image(Arc<RenderImage>),
    Text { body: String, truncated: bool },
    File(Option<PathBuf>),
}

impl PreviewContent {
    fn text(text: &str) -> Self {
        let end = text.floor_char_boundary(MAX_TEXT_PREVIEW.min(text.len()));
        Self::Text {
            body: text[..end].to_owned(),
            truncated: end < text.len(),
        }
    }
}

struct AttachmentPreview {
    palette: Palette,
    content: PreviewContent,
    focus: FocusHandle,
}

impl Render for AttachmentPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let palette = self.palette;
        let viewport = window.viewport_size();
        div()
            .id("attachment-preview-window")
            .track_focus(&self.focus)
            .tab_group()
            .size_full()
            .min_h_0()
            .bg(palette.bg)
            .p_4()
            .text_color(palette.text)
            .on_key_down(|event, window, _| {
                if event.keystroke.key == "escape" {
                    window.remove_window();
                }
            })
            .child(match &self.content {
                PreviewContent::Image(image) => img(image.clone())
                    .w((viewport.width - px(32.0)).max(px(0.0)))
                    .h((viewport.height - px(32.0)).max(px(0.0)))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                PreviewContent::Text { body, truncated } => div()
                    .id("attachment-preview-text")
                    .size_full()
                    .overflow_y_scroll()
                    .text_size(px(14.0))
                    .line_height(px(22.0))
                    .child(super::rich_text::selectable_plain(body, palette))
                    .when(*truncated, |view| {
                        view.child(
                            div()
                                .mt_3()
                                .text_color(palette.muted)
                                .child("仅预览前 32 KiB"),
                        )
                    })
                    .into_any_element(),
                PreviewContent::File(path) => div()
                    .flex()
                    .flex_col()
                    .items_start()
                    .gap_2()
                    .child("此文件格式无可显示的预览。")
                    .when_some(path.clone(), |view, path| {
                        view.child(
                            action("reveal-file", "在文件夹中显示", palette, true)
                                .on_click(move |_, _, cx| cx.reveal_path(&path)),
                        )
                    })
                    .into_any_element(),
            })
    }
}

impl Shell {
    pub(super) fn preview_tool_text(&self, label: &str, text: &str, cx: &mut Context<Self>) {
        let label = label.to_owned();
        let palette = self.palette;
        let content = PreviewContent::text(text);
        cx.defer(move |cx| open_preview(&label, palette, content, cx));
    }

    pub(super) fn preview_encoded_image(
        label: String,
        mime: &str,
        data: String,
        is_current: impl FnOnce(&Self) -> bool + 'static,
        cx: &mut Context<Self>,
    ) {
        let format = image_format(mime);
        let decode =
            cx.background_spawn(async move { format.and_then(|format| raster(&data, format)) });
        cx.spawn(async move |this, cx| {
            let image = decode.await;
            let _ = this.update(cx, |shell, cx| {
                if !is_current(shell) {
                    return;
                }
                if let Some(image) = image {
                    let palette = shell.palette;
                    cx.defer(move |cx| open_image_preview(&label, palette, image, cx));
                } else {
                    shell.show_workbench_notice(
                        shell.tr("无法预览图片", "Could not preview image"),
                        Duration::from_secs(3),
                        cx,
                    );
                }
            });
        })
        .detach();
    }
}

fn open_image_preview(label: &str, palette: Palette, image: Arc<RenderImage>, cx: &mut App) {
    open_preview(label, palette, PreviewContent::Image(image), cx);
}

fn open_preview(label: &str, palette: Palette, content: PreviewContent, cx: &mut App) {
    let bounds = Bounds::centered(None, size(px(850.0), px(650.0)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(360.0), px(250.0))),
        titlebar: Some(TitlebarOptions {
            title: Some(label.to_owned().into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    if let Err(error) = cx.open_window(options, |window, cx| {
        cx.new(|cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            AttachmentPreview {
                palette,
                content,
                focus,
            }
        })
    }) {
        eprintln!("Could not open attachment preview: {error}");
    }
}

enum OpenAttachment {
    Preview(PreviewContent),
    System(PathBuf),
    Temporary(tempfile::TempPath),
}

impl OpenAttachment {
    fn open(self, title: &str, palette: Palette, cx: &mut App) {
        match self {
            Self::Preview(content) => open_preview(title, palette, content, cx),
            Self::System(path) => cx.open_with_system(&path),
            Self::Temporary(path) => {
                cx.open_with_system(&path);
                if !cx.has_global::<PreviewFiles>() {
                    cx.set_global(PreviewFiles::default());
                }
                cx.global_mut::<PreviewFiles>().0.push(path);
            }
        }
    }
}

fn preview_bytes(bytes: &[u8], path: Option<PathBuf>) -> PreviewContent {
    if let Some(format) = image::guess_format(bytes).ok().filter(|format| {
        matches!(
            format,
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
        )
    }) && let Some(image) = preview_raster(bytes, format)
    {
        return PreviewContent::Image(image);
    }
    if !bytes.contains(&0)
        && let Ok(text) = std::str::from_utf8(bytes)
    {
        return PreviewContent::text(text);
    }
    PreviewContent::File(path)
}

fn staged_preview(
    root: &Path,
    relative_path: &str,
    system: bool,
) -> std::io::Result<OpenAttachment> {
    let root = root.canonicalize()?;
    let path = root.join(relative_path);
    if !path.starts_with(&root) || path.canonicalize()? != path || !path.is_file() {
        return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
    }
    if system {
        return Ok(OpenAttachment::System(path));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)?
        .take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut bytes)?;
    let content = if bytes.len() > MAX_FILE_BYTES {
        PreviewContent::File(Some(path))
    } else {
        preview_bytes(&bytes, Some(path))
    };
    Ok(OpenAttachment::Preview(content))
}

fn encoded_preview(block: &Block, extension: Option<&str>) -> std::io::Result<OpenAttachment> {
    let bytes = block
        .encoded()
        .and_then(|encoded| decode(encoded, MAX_FILE_BYTES))
        .ok_or(std::io::ErrorKind::InvalidData)?;
    if let Some(extension) = extension {
        let suffix = format!(".{extension}");
        let mut file = tempfile::Builder::new()
            .prefix("workrpi-attachment-")
            .suffix(&suffix)
            .tempfile()?;
        file.write_all(&bytes)?;
        Ok(OpenAttachment::Temporary(file.into_temp_path()))
    } else {
        Ok(OpenAttachment::Preview(preview_bytes(&bytes, None)))
    }
}

fn open_attachment(
    state: &gpui::Entity<FileState>,
    label: &str,
    palette: Palette,
    load: impl FnOnce() -> std::io::Result<OpenAttachment> + Send + 'static,
    cx: &mut App,
) {
    if state.read(cx).opening {
        return;
    }
    state.update(cx, |state, cx| {
        state.opening = true;
        state.status = None;
        cx.notify();
    });
    let label = label.to_owned();
    let task = cx.background_spawn(async move { load() });
    let state = state.downgrade();
    cx.spawn(async move |cx| {
        let result = task.await;
        let _ = cx.update(|cx| {
            let _ = state.update(cx, |state, cx| {
                state.opening = false;
                state.status = result.is_err().then_some("无法打开附件");
                cx.notify();
            });
            if let Ok(preview) = result {
                preview.open(&label, palette, cx);
            }
        });
    })
    .detach();
}

fn save_file(path: &Path, block: &Block, text: bool) -> std::io::Result<()> {
    let invalid = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let directory = path.parent().ok_or_else(invalid)?;
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    if text {
        let text = block
            .text()
            .filter(|text| text.len() <= MAX_FILE_BYTES)
            .ok_or_else(invalid)?;
        file.write_all(text.as_bytes())?;
    } else {
        let bytes = block
            .encoded()
            .and_then(|data| decode(data, MAX_FILE_BYTES))
            .ok_or_else(invalid)?;
        file.write_all(&bytes)?;
    }
    file.persist(path)?;
    Ok(())
}

#[derive(IntoElement)]
struct BlockCard {
    source: Block,
    palette: Palette,
    keyboard: bool,
    project: Option<Arc<Path>>,
    tool_result: bool,
    max_width: f32,
    image_name: Option<SharedString>,
}

impl RenderOnce for BlockCard {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Some(value) = self.source.value() else {
            return div().into_any_element();
        };
        let mime = value["mimeType"]
            .as_str()
            .or_else(|| value["mediaType"].as_str())
            .unwrap_or_default();
        let project_file = project_file_block(value);
        let filename = project_file
            .or_else(|| legacy_text_file(value))
            .map(|(name, _)| name)
            .or_else(|| value["name"].as_str())
            .or_else(|| value["filename"].as_str())
            .map(name)
            .filter(|name| !name.is_empty());
        let url = value["url"].as_str().and_then(markdown::safe_href);
        let kind = block_kind(value).unwrap_or_else(|| {
            let filename = filename.as_deref().unwrap_or_default();
            if project_file.is_some() {
                attachment_link_kind(filename).unwrap_or(Kind::File(FileFormat::Generic))
            } else {
                Kind::File(FileFormat::detect(filename, mime))
            }
        });
        let image_name = self
            .image_name
            .as_ref()
            .filter(|_| kind == Kind::Image)
            .map(SharedString::as_str);
        let label = filename
            .as_deref()
            .or(image_name)
            .unwrap_or_else(|| kind.label(""));
        let palette = self.palette;
        if let Some((_, relative_path)) = project_file {
            return self
                .project_card(kind, label, relative_path, window, cx)
                .into_any_element();
        }
        if let Some(encoded) = self.source.encoded().filter(|_| kind == Kind::Image)
            && let Some(format) = image_format(mime)
            && encoded.len() <= MAX_IMAGE_BYTES.div_ceil(3) * 4
        {
            let state = window.use_keyed_state("image-thumbnail", cx, |_, cx| {
                ImageLoad::new(encoded, format, cx)
            });
            // A streaming snapshot may replace a content block at the same position.
            let previous = state.read(cx);
            if previous.format != format || previous.encoded.as_ref() != encoded {
                state.update(cx, |state, cx| *state = ImageLoad::new(encoded, format, cx));
            }
            let current = state.read(cx);
            return match &current.result {
                None => self.card(kind, label, "正在读取图片").into_any_element(),
                Some(None) => self
                    .inline_file(kind, label, mime, window, cx)
                    .into_any_element(),
                Some(Some(image)) => {
                    let dimensions = image.size(0);
                    let height = if self.tool_result { 240.0 } else { 180.0 };
                    let aspect = dimensions.width.0 as f32 / dimensions.height.0 as f32;
                    let width = if self.tool_result {
                        (height * aspect).clamp(100.0, 440.0)
                    } else {
                        (height * aspect).min(self.max_width.min(360.0))
                    };
                    let picture = img(image.clone())
                        .w_full()
                        .h(px(height.min(width / aspect)))
                        .object_fit(ObjectFit::Contain);
                    let open = {
                        let title = label.to_owned();
                        let image = image.clone();
                        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                            open_image_preview(&title, palette, image.clone(), cx);
                        }
                    };
                    if !self.tool_result {
                        return div()
                            .id("attachment-image")
                            .w(px(width))
                            .max_w_full()
                            .rounded(px(8.0))
                            .overflow_hidden()
                            .cursor_pointer()
                            .tab_index(0)
                            .tab_stop(self.keyboard)
                            .focus(|image| image.shadow_md())
                            .on_click(open)
                            .child(picture)
                            .into_any_element();
                    }
                    card_frame(palette, true)
                        .w(px(width.max(220.0)))
                        .child(
                            card_title(kind, label, None, palette).child(
                                action("image-preview", "预览", palette, self.keyboard)
                                    .on_click(open.clone()),
                            ),
                        )
                        .child(
                            div()
                                .id("attachment-image")
                                .cursor_pointer()
                                .border_t_1()
                                .border_color(palette.line)
                                .bg(palette.bg)
                                .p_2()
                                .on_click(open)
                                .child(picture),
                        )
                        .into_any_element()
                }
            };
        }
        if (matches!(kind, Kind::File(_)) && self.source.text().is_some())
            || self.source.encoded().is_some()
        {
            return self
                .inline_file(kind, label, mime, window, cx)
                .into_any_element();
        }
        if let Some(url) = url {
            return link_card(kind, label, url, palette, self.keyboard, self.tool_result)
                .into_any_element();
        }
        self.card(kind, label, "没有可用的附件内容")
            .into_any_element()
    }
}

impl BlockCard {
    fn card(&self, kind: Kind, label: &str, status: &str) -> Div {
        card_frame(self.palette, self.tool_result)
            .w(px(360.0))
            .child(card_title(kind, label, Some(status), self.palette))
    }

    fn project_card(
        &self,
        kind: Kind,
        label: &str,
        relative_path: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let palette = self.palette;
        let Some(root) = self.project.clone() else {
            return self.card(kind, label, "附件保存在原本机项目中");
        };
        let relative_path = relative_path.to_owned();
        let state = window.use_state(cx, |_, _| FileState::default());
        let current = state.read(cx);
        let system = system_preview_extension(label, "", kind).is_some();
        let title = label.to_owned();
        card_frame(palette, self.tool_result).w(px(400.0)).child(
            card_title(
                kind,
                label,
                current.status.or(Some(kind.label(label))),
                palette,
            )
            .child(
                action(
                    "project-attachment",
                    if current.opening {
                        "正在打开…"
                    } else if system {
                        kind.open_label()
                    } else {
                        "预览"
                    },
                    palette,
                    self.keyboard && !current.opening,
                )
                .on_click(move |_, _, cx| {
                    let root = root.clone();
                    let relative_path = relative_path.clone();
                    open_attachment(
                        &state,
                        &title,
                        palette,
                        move || staged_preview(&root, &relative_path, system),
                        cx,
                    );
                }),
            ),
        )
    }

    fn inline_file(
        &self,
        kind: Kind,
        label: &str,
        mime: &str,
        window: &mut Window,
        cx: &mut App,
    ) -> Div {
        let palette = self.palette;
        let text = (matches!(kind, Kind::File(_)))
            .then(|| self.source.text())
            .flatten();
        let extension = playback_extension(kind, mime);
        let state = window.use_state(cx, |_, _| FileState::default());
        let current = state.read(cx);
        let mut title = card_title(kind, label, Some(kind.label(label)), palette).child({
            let source = self.source.clone();
            let filename = label.to_owned();
            let system = system_preview_extension(label, mime, kind);
            let is_text = text.is_some();
            let state = state.clone();
            action(
                "file-preview",
                if current.opening {
                    "正在打开…"
                } else if !is_text && system.is_some() {
                    kind.open_label()
                } else {
                    "预览"
                },
                palette,
                self.keyboard && !current.opening,
            )
            .on_click(move |_, _, cx| {
                if let Some(text) = is_text.then(|| source.text()).flatten() {
                    open_preview(&filename, palette, PreviewContent::text(text), cx);
                } else {
                    let (source, system) = (source.clone(), system.clone());
                    open_attachment(
                        &state,
                        &filename,
                        palette,
                        move || encoded_preview(&source, system.as_deref()),
                        cx,
                    );
                }
            })
        });
        let mut suggested = if label == kind.label(label) {
            "attachment".to_owned()
        } else {
            label.to_owned()
        };
        let suggested_ext = extension.or(text.is_some().then_some("txt"));
        if let Some(ext) = suggested_ext
            && (Path::new(&suggested).extension().is_none()
                || extension.is_some() && !has_extension(Path::new(&suggested), ext))
        {
            suggested.push('.');
            suggested.push_str(ext);
        }
        let save_label = if extension.is_some() {
            "保存并播放"
        } else {
            "保存"
        };
        let source = self.source.clone();
        let is_text = text.is_some();
        let file_status = current.status;
        title = title.child(if current.saving {
            div()
                .flex_none()
                .text_size(px(12.0))
                .text_color(palette.muted)
                .child("正在保存…")
                .into_any_element()
        } else {
            action("file-save", save_label, palette, self.keyboard)
                .on_click(move |_, _, cx| {
                    state.update(cx, |state, cx| {
                        state.saving = true;
                        state.status = None;
                        cx.notify();
                    });
                    let directory = std::env::current_dir().unwrap_or_default();
                    let selected = cx.prompt_for_new_path(&directory, Some(&suggested));
                    let source = source.clone();
                    let executor = cx.background_executor().clone();
                    let state = state.downgrade();
                    cx.spawn(async move |cx| {
                        let result = match selected.await {
                            Ok(Ok(Some(path))) => {
                                let output = path.clone();
                                executor
                                    .spawn(async move { save_file(&output, &source, is_text) })
                                    .await
                                    .map(|()| Some(path))
                            }
                            Ok(Ok(None)) => Ok(None),
                            _ => Err(std::io::Error::other("选择保存位置失败")),
                        };
                        let _ = cx.update(|cx| {
                            let status = match result {
                                Ok(Some(path)) => match extension {
                                    Some(ext) if has_extension(&path, ext) => {
                                        cx.open_with_system(&path);
                                        Some("已保存")
                                    }
                                    Some(_) => Some("已保存，文件扩展名与媒体格式不符"),
                                    None => Some("已保存"),
                                },
                                Ok(None) => None,
                                Err(_) => Some("无法保存附件"),
                            };
                            let _ = state.update(cx, |state, cx| {
                                state.saving = false;
                                state.status = status;
                                cx.notify();
                            });
                        });
                    })
                    .detach();
                })
                .into_any_element()
        });
        card_frame(palette, self.tool_result)
            .w(px(400.0))
            .child(title)
            .when_some(file_status, |card, status| {
                card.child(
                    div()
                        .px(px(10.0))
                        .pb(px(8.0))
                        .text_size(px(11.0))
                        .text_color(palette.muted)
                        .child(status),
                )
            })
    }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
}

fn card_frame(palette: Palette, framed: bool) -> Div {
    div()
        .max_w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .when(framed, |card| {
            card.border_1()
                .border_color(palette.line)
                .bg(palette.subtle)
                .rounded(px(10.0))
                .overflow_hidden()
        })
}

fn card_title(kind: Kind, label: &str, subtitle: Option<&str>, palette: Palette) -> Div {
    let accent = kind.accent(palette);
    div()
        .flex()
        .items_center()
        .min_w_0()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(7.0))
        .child(
            div()
                .flex_none()
                .size(px(28.0))
                .rounded(px(6.0))
                .bg(accent.map_or(palette.hover, |accent| {
                    palette.subtle.blend(accent.opacity(0.14))
                }))
                .flex()
                .items_center()
                .justify_center()
                .child(icon(kind.icon(), 15.0, accent.unwrap_or(palette.text))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.0))
                        .text_color(palette.text)
                        .font_weight(FontWeight::MEDIUM)
                        .child(label.to_owned()),
                )
                .when_some(
                    subtitle.filter(|subtitle| *subtitle != label),
                    |column, subtitle| {
                        column.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(accent.unwrap_or(palette.muted))
                                .child(subtitle.to_owned()),
                        )
                    },
                ),
        )
}

fn action(
    id: &'static str,
    label: &'static str,
    palette: Palette,
    keyboard: bool,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .flex_none()
        .flex()
        .items_center()
        .h(px(29.0))
        .px(px(6.0))
        .rounded(px(5.0))
        .cursor_pointer()
        .tab_index(0)
        .tab_stop(keyboard)
        .focus(move |button| button.bg(palette.hover))
        .hover(move |button| button.bg(palette.hover))
        .text_size(px(12.0))
        .text_color(palette.text)
        .child(label)
}

fn link_card(
    kind: Kind,
    label: &str,
    url: String,
    palette: Palette,
    keyboard: bool,
    framed: bool,
) -> Div {
    card_frame(palette, framed).w(px(360.0)).child(
        card_title(kind, label, Some(kind.label(label)), palette).child(
            action("attachment-open", kind.open_label(), palette, keyboard)
                .on_click(move |_, _, cx| cx.open_url(&url)),
        ),
    )
}

/// Preserve ordinary links in prose and give standalone download links a card.
pub(super) fn markdown_link(children: &[Node], palette: Palette, keyboard: bool) -> Option<Div> {
    if let [
        Node::Image {
            alt,
            href: Some(url),
        },
    ] = children
    {
        let label = if alt.trim().is_empty() { "图片" } else { alt };
        return Some(link_card(
            Kind::Image,
            label,
            url.clone(),
            palette,
            keyboard,
            true,
        ));
    }
    let [
        Node::Link {
            href: Some(url),
            children,
        },
    ] = children
    else {
        return None;
    };
    let path = url
        .split(['?', '#'])
        .next()?
        .split_once("://")?
        .1
        .split_once('/')?
        .1;
    let filename = path.rsplit('/').next()?;
    let kind = attachment_link_kind(filename)?;
    let label = match children.as_slice() {
        [Node::Text { text }] if !text.trim().is_empty() => text,
        _ => filename,
    };
    Some(link_card(kind, label, url.clone(), palette, keyboard, true))
}

fn attachment_link_kind(filename: &str) -> Option<Kind> {
    let (_, ext) = filename.rsplit_once('.')?;
    Some(match ext.to_ascii_lowercase().as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" => Kind::Image,
        "mp4" | "webm" | "mov" | "ogv" | "m4v" => Kind::Video,
        "mp3" | "wav" | "m4a" | "aac" | "ogg" | "oga" | "opus" | "flac" => Kind::Audio,
        ext => {
            let format = FileFormat::detect(filename, "");
            if format == FileFormat::Generic && !matches!(ext, "txt" | "md") {
                return None;
            }
            Kind::File(format)
        }
    })
}

pub(super) struct ToolImages {
    pub(super) text: String,
    pub(super) blocks: Vec<Value>,
}

pub(super) fn live_tool_images(output: &str) -> Option<ToolImages> {
    if !output.trim_start().starts_with(['{', '[']) || !output.contains("\"image\"") {
        return None;
    }
    let mut result: Value = serde_json::from_str(output).ok()?;
    if !work_core::api::events::has_image_content(&result) {
        return None;
    }
    let content = if result.is_object() && result.get("type").is_none() {
        result.get_mut("content")?.take()
    } else {
        result
    };
    let content = match content {
        Value::Array(content) => content,
        image => vec![image],
    };
    let (blocks, text): (Vec<_>, Vec<_>) = content
        .into_iter()
        .partition(|block| block["type"] == "image");
    let text = text
        .iter()
        .map(work_core::api::events::content_text)
        .collect();
    Some(ToolImages { text, blocks })
}

impl Shell {
    pub(super) fn attachment_cards(
        &self,
        history: &Arc<Vec<Value>>,
        attachments: &[ContentRef],
        max_width: f32,
    ) -> Div {
        self.attachment_card_list(history, attachments, max_width, None)
    }

    pub(super) fn tool_attachment_cards(
        &self,
        history: &Arc<Vec<Value>>,
        attachments: &[ContentRef],
        live_images: Vec<Value>,
        image_path: Option<&str>,
        max_width: f32,
    ) -> Div {
        let fallback = image_path
            .map(name)
            .filter(|name| !name.is_empty())
            .map(SharedString::from);
        self.attachment_card_list(
            history,
            attachments,
            max_width,
            Some((live_images, fallback)),
        )
    }

    fn attachment_card_list(
        &self,
        history: &Arc<Vec<Value>>,
        attachments: &[ContentRef],
        max_width: f32,
        tool: Option<(Vec<Value>, Option<SharedString>)>,
    ) -> Div {
        let palette = self.palette;
        let tool_result = tool.is_some();
        let (images, image_name) = tool.unwrap_or_default();
        let keyboard = self.navigation_keyboard_enabled() && self.overlay.is_none();
        let project = self
            .node
            .as_ref()
            .filter(|node| node.is_local())
            .and_then(|_| {
                self.project
                    .and_then(|index| self.snapshot.projects.get(index))
                    .map(|project| Arc::<Path>::from(Path::new(&project.path)))
            });
        div()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .min_w_0()
            .max_w(px(max_width))
            .children(
                attachments
                    .iter()
                    .map(|reference| Block::History {
                        history: Arc::clone(history),
                        reference: *reference,
                    })
                    .chain(
                        images
                            .into_iter()
                            .map(|block| Block::Inline(Arc::new(block))),
                    )
                    .enumerate()
                    .map(|(index, source)| {
                        div()
                            .id(("attachment", index))
                            .max_w_full()
                            .min_w_0()
                            .child(BlockCard {
                                source,
                                palette,
                                keyboard,
                                project: project.clone(),
                                tool_result,
                                max_width,
                                image_name: image_name.clone(),
                            })
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_viewmodel::{
        conversation::transcript_view::{self, Part},
        transcript::TranscriptOrder,
    };

    #[test]
    fn tool_images_keep_encoded_data_out_of_the_visible_output() {
        let image = json!({"type":"image","mediaType":"image/png","data":"image-bytes"});
        for result in [
            json!({"content":[{"type":"text","text":"Caption"}, image.clone()]}),
            json!([{"type":"text","text":"Caption"}, image.clone()]),
            image.clone(),
        ] {
            let preview = live_tool_images(&result.to_string()).unwrap();
            assert_eq!(preview.blocks, std::slice::from_ref(&image));
            assert_eq!(preview.text, if result == image { "" } else { "Caption" });
        }
        let metadata = json!({"content":"Caption", "details":image});
        assert!(live_tool_images(&metadata.to_string()).is_none());
    }

    #[test]
    fn sent_prompt_attachments_restore_native_blocks_for_editing() {
        let text = "\n\n附件 · notes.txt\n原始内容";
        let reference = format!(
            "\n\n项目附件 · slides.pdf\n路径：rpi-attachments/{}/slides.pdf",
            "a".repeat(64)
        );
        for (filename, text) in [("notes.txt", text), ("slides.pdf", reference.as_str())] {
            let attachment = draft_attachment(&json!({"type":"text", "text":text})).unwrap();
            assert_eq!(attachment.name, filename);
            assert_eq!(attachment.block, PromptBlock::Text { text: text.into() });
        }
        let image = draft_attachment(&json!({
            "type":"image", "mediaType":"image/png", "data":"original-data", "name":"screenshot.png"
        }))
        .unwrap();
        assert_eq!(image.name, "screenshot.png");
        assert_eq!(
            image.block,
            PromptBlock::Image {
                data: "original-data".into(),
                mime_type: "image/png".into()
            }
        );
        assert!(
            draft_attachment(&json!({"type":"image", "url":"https://example.com/image.png"}))
                .is_none()
        );
    }

    #[test]
    fn sent_text_attachment_previews_and_saves_its_original_contents() {
        let history = Arc::new(vec![json!({"role":"user", "content":[
            {"type":"text", "text":"Please review"},
            {"type":"text", "text":"\n\n附件 · notes.md\n# Example\n资料\n"},
        ]})]);
        let rows = TranscriptOrder::default().update("session", &history, &[]);
        let view = transcript_view::present_with_attachments(
            &rows,
            &history,
            &[],
            None,
            None,
            Default::default(),
            Some(claims),
        );
        let [
            Part::Message {
                text, attachments, ..
            },
        ] = view.parts.as_slice()
        else {
            panic!("expected a user message with its attachment");
        };
        assert_eq!(text, "Please review");
        let [reference] = attachments.as_slice() else {
            panic!("expected one attachment")
        };
        let block = Block::History {
            history,
            reference: *reference,
        };
        assert_eq!(block.text(), Some("# Example\n资料\n"));
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("notes.md");
        save_file(&output, &block, true).unwrap();
        assert!(save_file(&output, &block, false).is_err());
        assert_eq!(
            std::fs::read_to_string(output).unwrap(),
            "# Example\n资料\n"
        );
    }

    #[test]
    fn audio_blocks_keep_their_bytes_and_use_audio_playback_extensions() {
        let bytes = b"RIFF\x24\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x00\x00\x00\x00";
        let history = Arc::new(vec![json!({"role":"assistant", "content":[
            {"type":"audio", "mimeType":"audio/wav", "data": STANDARD.encode(bytes)}
        ]})]);
        let rows = TranscriptOrder::default().update("session", &history, &[]);
        let view = transcript_view::present_with_attachments(
            &rows,
            &history,
            &[],
            None,
            None,
            Default::default(),
            Some(claims),
        );
        let [Part::Message { attachments, .. }] = view.parts.as_slice() else {
            panic!("expected an audio-only message");
        };
        let [reference] = attachments.as_slice() else {
            panic!("expected one audio block")
        };
        let block = Block::History {
            history,
            reference: *reference,
        };
        assert!(block_kind(block.value().unwrap()) == Some(Kind::Audio));
        assert!(
            block_kind(&json!({"type":"attachment", "mimeType":"audio/mpeg"})) == Some(Kind::Audio)
        );
        assert_eq!(
            playback_extension(Kind::Audio, "audio/webm; codecs=opus"),
            Some("webm")
        );
        assert_eq!(playback_extension(Kind::Audio, "video/webm"), None);
        let directory = tempfile::tempdir().unwrap();
        let output = directory.path().join("clip.wav");
        save_file(&output, &block, false).unwrap();
        assert_eq!(std::fs::read(output).unwrap(), bytes);
    }

    #[test]
    fn staged_text_can_be_previewed_and_unknown_files_stay_in_the_project() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        std::fs::write(root.join("notes.txt"), "测试").unwrap();
        std::fs::write(root.join("unknown.bin"), [0, 1, 2]).unwrap();
        assert!(matches!(
            staged_preview(&root, "notes.txt", false).unwrap(),
            OpenAttachment::Preview(PreviewContent::Text { body, truncated: false }) if body == "测试"
        ));
        assert!(matches!(
            staged_preview(&root, "unknown.bin", false).unwrap(),
            OpenAttachment::Preview(PreviewContent::File(Some(path))) if path == root.join("unknown.bin")
        ));
        assert!(staged_preview(&root, "missing", false).is_err());
        assert_eq!(
            system_preview_extension("run.command", "", Kind::File(FileFormat::Generic)),
            None
        );
        assert_eq!(
            system_preview_extension("slides.pptx", "", Kind::File(FileFormat::Presentation))
                .as_deref(),
            Some("pptx")
        );
    }

    #[test]
    fn raster_preview_checks_the_declared_format_and_bounds() {
        let mut png = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 2, image::Rgba([240, 100, 20, 255]))
            .write_to(&mut png, ImageFormat::Png)
            .unwrap();
        let encoded = STANDARD.encode(png.into_inner());
        let preview = raster(&encoded, ImageFormat::Png).unwrap();
        assert_eq!(preview.as_bytes(0).unwrap()[..4], [20, 100, 240, 255]);
        assert!(raster(&encoded, ImageFormat::Jpeg).is_none());
        assert!(raster("data:image/png;base64,....", ImageFormat::Png).is_none());
        assert!(decode("AAAA", 2).is_none());
    }
}
