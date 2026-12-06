use std::{
    fs::File,
    io::{Cursor, Read},
    path::Path,
    sync::Arc,
};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui::{Context, Div, PathPromptOptions, RenderImage, Task, div, img, prelude::*, px};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, RgbaImage};
use serde_json::{Value, json};

use super::{Preferences, SaveStatus, Shell};

const SIZE: u32 = 128;
const MAX_PNG_BYTES: usize = 80 * 1024;
const MAX_SOURCE_BYTES: u64 = 16 * 1024 * 1024;

#[derive(Clone, Copy)]
pub(in crate::shell) enum AvatarRole {
    User,
    Assistant,
}

impl AvatarRole {
    const ALL: [Self; 2] = [Self::User, Self::Assistant];

    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Assistant => "assistant",
        }
    }

    pub(super) const fn switch_id(self) -> &'static str {
        match self {
            Self::User => "settings-avatar-user",
            Self::Assistant => "settings-avatar-assistant",
        }
    }
}

#[derive(Clone)]
struct Picture {
    png: Arc<str>,
    render: Arc<RenderImage>,
}

impl Picture {
    fn from_pixels(png: Arc<str>, mut pixels: RgbaImage) -> Self {
        // GPUI uploads raster frames in BGRA order.
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        Self {
            png,
            render: Arc::new(RenderImage::new([image::Frame::new(pixels)])),
        }
    }

    fn parse(png: &str) -> Option<Self> {
        if png.len() > MAX_PNG_BYTES.div_ceil(3) * 4 {
            return None;
        }
        let bytes = STANDARD.decode(png).ok()?;
        if bytes.len() > MAX_PNG_BYTES {
            return None;
        }
        let mut reader = ImageReader::with_format(Cursor::new(bytes), ImageFormat::Png);
        reader.limits(image_limits(SIZE, 1024 * 1024));
        let decoder = reader.into_decoder().ok()?;
        if decoder.dimensions() != (SIZE, SIZE) {
            return None;
        }
        let pixels = DynamicImage::from_decoder(decoder).ok()?.into_rgba8();
        Some(Self::from_pixels(png.into(), pixels))
    }

    fn read(path: &Path) -> Option<Self> {
        let meta = path.metadata().ok()?;
        if !meta.is_file() || meta.len() > MAX_SOURCE_BYTES {
            return None;
        }
        let mut bytes = Vec::new();
        File::open(path)
            .ok()?
            .take(MAX_SOURCE_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() as u64 > MAX_SOURCE_BYTES {
            return None;
        }
        let mut reader = ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()?;
        if !matches!(
            reader.format(),
            Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP)
        ) {
            return None;
        }
        reader.limits(image_limits(8192, 96 * 1024 * 1024));
        let decoder = reader.into_decoder().ok()?;
        let (width, height) = decoder.dimensions();
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_000_000 {
            return None;
        }
        let image = DynamicImage::from_decoder(decoder).ok()?;
        let square = width.min(height);
        let image = image.crop_imm((width - square) / 2, (height - square) / 2, square, square);
        let pixels = image
            .resize_exact(SIZE, SIZE, image::imageops::FilterType::Triangle)
            .into_rgba8();
        let mut png = Vec::new();
        image::ImageEncoder::write_image(
            image::codecs::png::PngEncoder::new(&mut png),
            &pixels,
            SIZE,
            SIZE,
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
        Some(Self::from_pixels(STANDARD.encode(png).into(), pixels))
    }
}

fn image_limits(dimension: u32, allocation: u64) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(dimension);
    limits.max_image_height = Some(dimension);
    limits.max_alloc = Some(allocation);
    limits
}

#[derive(Clone, Default)]
struct Avatar {
    visible: bool,
    picture: Option<Picture>,
}

impl Avatar {
    fn parse(value: &Value, role: AvatarRole) -> Result<Self, String> {
        if !value.is_object() {
            return Err(format!("avatars.{} 必须是 JSON 对象。", role.key()));
        }
        let visible = match value.get("visible") {
            None => false,
            Some(value) => value
                .as_bool()
                .ok_or_else(|| format!("avatars.{}.visible 必须是 true 或 false。", role.key()))?,
        };
        let picture = match value.get("png") {
            None | Some(Value::Null) => None,
            Some(value) => Some(value.as_str().and_then(Picture::parse).ok_or_else(|| {
                format!(
                    "avatars.{}.png 必须是通过外观设置导入的 Base64 PNG。",
                    role.key()
                )
            })?),
        };
        Ok(Self { visible, picture })
    }

    fn value(&self) -> Value {
        json!({"visible": self.visible, "png": self.picture.as_ref().map(|picture| picture.png.as_ref())})
    }

    fn preview(&self, size: f32) -> Div {
        let image = match &self.picture {
            Some(picture) => img(picture.render.clone()),
            None => img("branding/rpi-256.png"),
        };
        div()
            .size(px(size))
            .flex_none()
            .rounded_full()
            .overflow_hidden()
            .child(image.size(px(size)).rounded_full())
    }
}

#[derive(Clone, Default)]
pub(super) struct Avatars([Avatar; 2]);

impl Avatars {
    pub(super) fn parse(value: Option<&Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let object = value.as_object().ok_or("avatars 必须是 JSON 对象。")?;
        let mut avatars = Self::default();
        for role in AvatarRole::ALL {
            if let Some(value) = object.get(role.key()) {
                avatars.0[role as usize] = Avatar::parse(value, role)?;
            }
        }
        Ok(avatars)
    }

    pub(super) fn value(&self) -> Value {
        json!({"user": self.0[0].value(), "assistant": self.0[1].value()})
    }
}

#[derive(Default)]
pub(super) struct AvatarPicker {
    pending: Option<Task<()>>,
    error: Option<String>,
}

impl Shell {
    pub(in crate::shell) fn conversation_avatar_visible(&self, role: AvatarRole) -> bool {
        self.preferences.avatars.0[role as usize].visible
    }

    pub(in crate::shell) fn conversation_avatar(&self, role: AvatarRole) -> Option<Div> {
        let avatar = &self.preferences.avatars.0[role as usize];
        avatar
            .visible
            .then(|| avatar.preview(crate::shell::CONVERSATION_AVATAR_SIZE))
    }

    pub(super) fn avatar_controls(&self, role: AvatarRole, cx: &mut Context<Self>) -> Div {
        let avatar = &self.preferences.avatars.0[role as usize];
        let busy = self.settings.avatar_picker.pending.is_some();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(avatar.preview(30.0))
            .child(
                self.setting_switch(role.switch_id(), avatar.visible)
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.change_avatar(role, cx, |avatar| avatar.visible = !avatar.visible);
                    })),
            )
            .child(
                self.setting_choice(
                    ("settings-avatar-pick", role as usize),
                    self.tr("选择图片", "Choose Image"),
                    false,
                )
                .when(!busy, |button| {
                    button.on_click(cx.listener(move |shell, _, _, cx| shell.pick_avatar(role, cx)))
                }),
            )
            .when(avatar.picture.is_some(), |controls| {
                controls.child(
                    self.setting_choice(
                        ("settings-avatar-reset", role as usize),
                        self.tr("恢复默认", "Restore Default"),
                        false,
                    )
                    .on_click(cx.listener(move |shell, _, _, cx| {
                        shell.change_avatar(role, cx, |avatar| avatar.picture = None);
                    })),
                )
            })
    }

    pub(super) fn avatar_error(&self) -> Option<&str> {
        self.settings.avatar_picker.error.as_deref()
    }

    fn change_avatar(
        &mut self,
        role: AvatarRole,
        cx: &mut Context<Self>,
        edit: impl FnOnce(&mut Avatar),
    ) {
        let mut preferences = Preferences::from_value(&self.preferences.value());
        edit(&mut preferences.avatars.0[role as usize]);
        self.settings.avatar_picker.error = match self.settings.file.save(&mut preferences) {
            Ok(()) => {
                self.preferences = preferences;
                self.device_preferences_changed();
                self.settings.save_status = SaveStatus::Saved;
                None
            }
            Err(error) => Some(error.to_string()),
        };
        cx.notify();
    }

    fn pick_avatar(&mut self, role: AvatarRole, cx: &mut Context<Self>) {
        if self.settings.avatar_picker.pending.is_some() {
            return;
        }
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("选择头像图片", "Choose Avatar Image").into()),
        });
        let invalid = self.tr(
            "无法读取头像。请选择不超过 16 MiB 的 PNG、JPEG、GIF 或 WebP 图片。",
            "Could not read the avatar. Choose a PNG, JPEG, GIF, or WebP image up to 16 MiB.",
        );
        let unavailable = self.tr("无法打开图片选择器。", "Could not open the image picker.");
        let background = cx.background_executor().clone();
        self.settings.avatar_picker.error = None;
        self.settings.avatar_picker.pending = Some(cx.spawn(async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(selection)) => match selection.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => {
                        background
                            .spawn(async move { Picture::read(&path).ok_or(invalid).map(Some) })
                            .await
                    }
                    None => Ok(None),
                },
                _ => Err(unavailable),
            };
            let _ = this.update(cx, |shell, cx| {
                shell.settings.avatar_picker.pending = None;
                match result {
                    Ok(Some(picture)) => shell.change_avatar(role, cx, |avatar| {
                        avatar.picture = Some(picture);
                        avatar.visible = true;
                    }),
                    Ok(None) => {}
                    Err(error) => shell.settings.avatar_picker.error = Some(error.to_owned()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::settings::file::SettingsFile;

    #[test]
    fn custom_avatar_survives_source_removal_and_visibility_changes() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("avatar.png");
        let pixels = RgbaImage::from_fn(192, 128, |x, _| {
            image::Rgba(if !(32..160).contains(&x) {
                [0, 0, 255, 255]
            } else {
                [255, 0, 0, 255]
            })
        });
        pixels.save(&source).unwrap();
        let picture = Picture::read(&source).unwrap();
        let normalized = image::load_from_memory(&STANDARD.decode(&*picture.png).unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(normalized.dimensions(), (SIZE, SIZE));
        assert!(normalized.pixels().all(|pixel| pixel.0 == [255, 0, 0, 255]));
        std::fs::remove_file(source).unwrap();

        let path = dir.path().join("gpui-settings.json");
        let (mut file, mut preferences) = SettingsFile::load(Some(path.clone()));
        assert!(!preferences.avatars.0[0].visible && !preferences.avatars.0[1].visible);
        preferences.avatars.0[0] = Avatar {
            visible: true,
            picture: Some(picture.clone()),
        };
        file.save(&mut preferences).unwrap();
        let (mut file, mut preferences) = SettingsFile::load(Some(path.clone()));
        assert!(preferences.avatars.0[0].visible);
        assert_eq!(
            preferences.avatars.0[0].picture.as_ref().unwrap().png,
            picture.png
        );
        assert!(!preferences.avatars.0[1].visible);
        preferences.avatars.0[0].visible = false;
        preferences.avatars.0[1].visible = true;
        file.save(&mut preferences).unwrap();
        assert!(preferences.avatars.0[0].picture.is_some());
        assert!(preferences.avatars.0[1].picture.is_none());
        preferences.avatars.0[0].picture = None;
        file.save(&mut preferences).unwrap();
        let (_, restored) = SettingsFile::load(Some(path));
        assert!(!restored.avatars.0[0].visible);
        assert!(restored.avatars.0[0].picture.is_none());
        assert!(restored.avatars.0[1].visible);
    }

    #[test]
    fn settings_editor_rejects_invalid_avatar_images_and_flags() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("gpui-settings.json");
        let original = br#"{"avatars":{"assistant":{"visible":true}}}"#;
        std::fs::write(&path, original).unwrap();
        let (mut file, preferences) = SettingsFile::load(Some(path.clone()));
        assert!(preferences.avatars.0[1].visible);
        for input in [
            br#"{"avatars":{"assistant":{"visible":"true"}}}"#.as_slice(),
            br#"{"avatars":{"user":{"png":"AAAA"}}}"#,
        ] {
            assert!(file.save_text(original, input).is_err());
        }
        assert_eq!(std::fs::read(path).unwrap(), original);
    }
}
