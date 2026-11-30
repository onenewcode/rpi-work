//! Native file dialogs for portable theme documents.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

use gpui::{Context, Div, PathPromptOptions, Task, Window, div, prelude::*};
use serde_json::Value;
use work_viewmodel::theme::theme_contract::{self, MAX_THEME_JSON_BYTES, Theme};

use super::{ColorMode, Preferences, SaveStatus, Shell};

#[derive(Default)]
pub(super) struct ThemeFiles {
    pending: Option<Task<()>>,
    status: Option<Result<&'static str, String>>,
}

struct ImportedTheme {
    definition: Theme,
    color: Option<ColorMode>,
    compact: Option<bool>,
}

impl ImportedTheme {
    fn read(path: &Path) -> Result<Self, String> {
        let mut bytes = Vec::new();
        if !path
            .metadata()
            .map_err(|error| error.to_string())?
            .is_file()
        {
            return Err("请选择普通 JSON 文件。".into());
        }
        File::open(path)
            .map_err(|error| error.to_string())?
            .take(MAX_THEME_JSON_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        if bytes.len() > MAX_THEME_JSON_BYTES {
            return Err("主题 JSON 不得超过 64 KiB。".into());
        }
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
        let value: Value = serde_json::from_slice(bytes).map_err(|error| error.to_string())?;
        let (definition, mode, density) = theme_contract::parse_theme_document(&value)?;
        Ok(Self {
            definition,
            color: mode.map(ColorMode::from_id),
            compact: density.map(|value| value == "compact"),
        })
    }

    fn apply(self, preferences: &mut Preferences) -> Result<(), String> {
        let id = self.definition.id.clone();
        preferences.custom_themes.insert(self.definition)?;
        preferences.theme = id;
        if let Some(color) = self.color {
            preferences.color = color;
        }
        if let Some(compact) = self.compact {
            preferences.compact = compact;
        }
        Ok(())
    }
}

fn write_theme(path: &Path, document: &Value) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::NotFound)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, document)?;
    file.write_all(b"\n")?;
    file.persist_noclobber(path).map_err(|error| error.error)?;
    Ok(())
}

impl Shell {
    pub(super) fn theme_file_controls(&self, cx: &mut Context<Self>) -> Div {
        let files = &self.settings.theme_files;
        let busy = files.pending.is_some();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div().flex().flex_wrap().gap_2().children([
                    self.setting_choice(
                        "settings-theme-import",
                        self.tr("导入主题", "Import Theme"),
                        false,
                    )
                    .when(!busy, |button| {
                        button.on_click(cx.listener(|shell, _, window, cx| {
                            shell.import_theme(window, cx);
                        }))
                    }),
                    self.setting_choice(
                        "settings-theme-export",
                        self.tr("导出主题", "Export Theme"),
                        false,
                    )
                    .when(!busy, |button| {
                        button.on_click(cx.listener(|shell, _, window, cx| {
                            shell.export_theme(window, cx);
                        }))
                    }),
                ]),
            )
            .when_some(files.status.as_ref(), |control, status| match status {
                Ok(message) => control.child(self.text(*message, 12.0, self.palette.muted)),
                Err(message) => {
                    control.child(self.text(message.clone(), 12.0, self.palette.danger))
                }
            })
    }

    fn import_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(self.tr("导入主题", "Import Theme").into()),
        });
        let picker_error = self.tr(
            "无法打开主题文件选择器。",
            "Could not open the theme picker.",
        );
        let success = self.tr("主题已导入并应用。", "Theme imported and applied.");
        let background = cx.background_executor().clone();
        self.settings.theme_files.status = None;
        self.settings.theme_files.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(selection)) => match selection.and_then(|paths| paths.into_iter().next()) {
                    Some(path) => {
                        background
                            .spawn(async move { ImportedTheme::read(&path).map(Some) })
                            .await
                    }
                    None => Ok(None),
                },
                _ => Err(picker_error.to_owned()),
            };
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |shell, cx| {
                    let status = result
                        .and_then(|theme| {
                            let Some(theme) = theme else { return Ok(None) };
                            let mut preferences =
                                Preferences::from_value(&shell.preferences.value());
                            theme.apply(&mut preferences)?;
                            shell
                                .settings
                                .file
                                .save(&mut preferences)
                                .map_err(|error| error.to_string())?;
                            shell.preferences = preferences;
                            shell.device_preferences_changed();
                            shell.settings.save_status = SaveStatus::Saved;
                            shell.apply_appearance(window.appearance(), true);
                            Ok(Some(success))
                        })
                        .transpose();
                    shell.settings.theme_files = ThemeFiles {
                        pending: None,
                        status,
                    };
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn export_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let preferences = &self.preferences;
        let theme = preferences.theme_definition();
        let document = theme_contract::theme_document(
            theme,
            preferences.color.id(),
            if preferences.compact {
                "compact"
            } else {
                "standard"
            },
        );
        let suggested = format!("{}.json", theme.id);
        let directory = std::env::current_dir().unwrap_or_default();
        let prompt = cx.prompt_for_new_path(&directory, Some(&suggested));
        let picker_error = self.tr(
            "无法选择主题保存位置。",
            "Could not choose a location for the theme.",
        );
        let success = self.tr("主题已导出。", "Theme exported.");
        let exists = self.tr(
            "文件已存在，请选择新的文件名。",
            "The file already exists. Choose a new filename.",
        );
        let background = cx.background_executor().clone();
        self.settings.theme_files.status = None;
        self.settings.theme_files.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let status = match prompt.await {
                Ok(Ok(Some(path))) => Some(
                    background
                        .spawn(async move {
                            write_theme(&path, &document)
                                .map(|()| success)
                                .map_err(|error| {
                                    if error.kind() == io::ErrorKind::AlreadyExists {
                                        exists.to_owned()
                                    } else {
                                        error.to_string()
                                    }
                                })
                        })
                        .await,
                ),
                Ok(Ok(None)) => None,
                _ => Some(Err(picker_error.to_owned())),
            };
            let _ = this.update(cx, |shell, cx| {
                shell.settings.theme_files = ThemeFiles {
                    pending: None,
                    status,
                };
                cx.notify();
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{Palette, preset, presets};
    use gpui::rgb;

    #[test]
    fn built_in_themes_export_and_can_be_selected_by_import() {
        let dir = tempfile::tempdir().unwrap();
        let mut preferences = Preferences::default();
        for theme in presets() {
            let path = dir.path().join(format!("{}.json", theme.id));
            let document = theme_contract::theme_document(theme, "dark", "compact");
            write_theme(&path, &document).unwrap();
            ImportedTheme::read(&path)
                .unwrap()
                .apply(&mut preferences)
                .unwrap();
            assert_eq!(preferences.theme_definition(), theme);
            assert_eq!(preferences.color.id(), "dark");
            assert!(preferences.compact);
            assert!(preferences.custom_themes.iter().next().is_none());
        }
    }

    #[test]
    fn custom_v2_theme_round_trips_and_drives_the_desktop_palette_and_reading_metrics() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("amber.json");
        let mut theme = preset("codex").unwrap().clone();
        theme.id = "amber".into();
        theme.light.bg = "#fff8e9".into();
        theme.dark.bg = "#291f15".into();
        let mut design = theme.effective_design();
        design.typography.message_size = 20;
        design.typography.code_size = 14;
        design.typography.message_line_height = 1.5;
        theme.design = Some(design);
        let document = theme_contract::theme_document(&theme, "system", "standard");
        write_theme(&path, &document).unwrap();
        assert_eq!(
            write_theme(&path, &Value::Null).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        let mut preferences = Preferences::default();
        ImportedTheme::read(&path)
            .unwrap()
            .apply(&mut preferences)
            .unwrap();
        assert_eq!(preferences.theme_definition(), &theme);
        assert_eq!(preferences.font_size(), 20.0);
        assert_eq!(preferences.line_height(), 30.0);
        assert_eq!(preferences.code_size(), 14.0);
        let selected = preferences.theme_definition();
        assert_eq!(
            Palette::from_theme(selected, false, false).bg,
            rgb(0xfff8e9).into()
        );
        assert_eq!(
            Palette::from_theme(selected, true, false).bg,
            rgb(0x291f15).into()
        );

        let different = dir.path().join("conflict.json");
        let mut conflicting = theme.clone();
        conflicting.name = "Another theme".into();
        write_theme(
            &different,
            &theme_contract::theme_document(&conflicting, "light", "compact"),
        )
        .unwrap();
        let original = preferences.value();
        assert!(
            ImportedTheme::read(&different)
                .unwrap()
                .apply(&mut preferences)
                .is_err()
        );
        assert_eq!(preferences.value(), original);
    }

    #[test]
    fn rejects_invalid_and_oversized_theme_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("invalid.json");
        std::fs::write(&path, vec![b' '; MAX_THEME_JSON_BYTES + 1]).unwrap();
        assert!(ImportedTheme::read(&path).is_err());
        std::fs::write(&path, b"{}").unwrap();
        assert!(ImportedTheme::read(&path).is_err());
        assert!(ImportedTheme::read(dir.path()).is_err());
    }
}
