//! Resolve the tool output shown by the conversation card.

use std::borrow::Cow;

use gpui::Div;
use serde_json::Value;
use work_viewmodel::conversation::{tool_display, transcript_view::ToolView};

use super::{
    Shell, codemode_output, message_attachments, tool_files::CapturedFile, tool_preview::ToolDiff,
};

type Renderer = fn(&Shell, &str) -> Option<Div>;

// A renderer may decline an output. The card then displays the original text.
const RENDERERS: &[(&str, Renderer)] = &[("codemode", codemode_output::render)];

pub(super) struct ToolResult<'a> {
    pub(super) text: Cow<'a, str>,
    pub(super) live_images: Vec<Value>,
    pub(super) image_result: bool,
    pub(super) diff: Option<ToolDiff>,
    renderer: Option<Renderer>,
}

impl<'a> ToolResult<'a> {
    pub(super) fn present(block: &'a ToolView, history: &[Value], arguments: &str) -> Self {
        let name = block.name.as_str();
        let (mut text, live_images) = block
            .result_message
            .is_none()
            .then(|| message_attachments::live_tool_images(&block.output))
            .flatten()
            .map_or_else(
                || (Cow::Borrowed(block.output.as_str()), Vec::new()),
                |output| (Cow::Owned(output.text), output.blocks),
            );
        let image_result = !live_images.is_empty()
            || block.attachments.iter().any(|reference| {
                reference
                    .get(history)
                    .is_some_and(work_core::api::events::has_image_content)
            });
        let rendered_text = text.as_ref();
        let observed_patch = tool_display::is_file_change(name)
            .then(|| {
                block
                    .result_message
                    .and_then(|index| history.get(index))
                    .and_then(|message| message["details"]["patch"].as_str())
                    .or_else(|| {
                        (rendered_text.starts_with("diff --git ")
                            || rendered_text.starts_with("--- "))
                        .then_some(rendered_text)
                    })
            })
            .flatten();
        let observed_diff = observed_patch.and_then(ToolDiff::observed);
        if observed_diff.is_some() && observed_patch == Some(rendered_text) {
            text = Cow::Borrowed("");
        }
        let name_key = name.strip_prefix("functions.").unwrap_or(name);
        let renderer = RENDERERS
            .iter()
            .find_map(|&(kind, render)| (kind == name_key).then_some(render));
        Self {
            text,
            live_images,
            image_result,
            diff: observed_diff.or_else(|| ToolDiff::requested(name, arguments)),
            renderer,
        }
    }

    pub(super) fn captured_file(
        &self,
        block: &ToolView,
        history: &[Value],
    ) -> Option<CapturedFile> {
        if block.status != "completed" {
            return None;
        }
        if !self.image_result {
            return Some(CapturedFile::Text(self.text.to_string()));
        }
        self.live_images
            .iter()
            .chain(
                block
                    .attachments
                    .iter()
                    .filter_map(|reference| reference.get(history)),
            )
            .filter(|image| work_core::api::events::has_image_content(image))
            .find_map(|image| {
                let mime = image["mimeType"]
                    .as_str()
                    .or_else(|| image["mediaType"].as_str())?;
                Some(CapturedFile::Image {
                    mime: mime.to_owned(),
                    data: image["data"].as_str()?.to_owned(),
                })
            })
    }

    pub(super) fn prefers_open(&self) -> bool {
        self.image_result || self.diff.is_some() || self.renderer.is_some()
    }

    pub(super) fn render_structured(&self, shell: &Shell) -> Option<Div> {
        (self.renderer?)(shell, &self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use work_core::{MessageBlock, ToolStatus};
    use work_viewmodel::{
        conversation::transcript_view::{self, ActivityItem, Part},
        transcript::TranscriptOrder,
    };

    fn tool(name: &str, output: &str) -> ToolView {
        let blocks = [MessageBlock::ToolCall {
            id: "call".into(),
            name: name.into(),
            arguments: "{}".into(),
            output: output.into(),
            status: ToolStatus::Completed,
        }];
        let rows = TranscriptOrder::default().update("fixture", &[], &blocks);
        let view = transcript_view::present(&rows, &[], &blocks, None, None, Default::default());
        let Ok([Part::Activity { items, .. }]) = <[Part; 1]>::try_from(view.parts) else {
            panic!("expected a tool card");
        };
        let Ok([ActivityItem::Tool { block, .. }]) = <[ActivityItem; 1]>::try_from(items) else {
            panic!("expected a single tool call");
        };
        block
    }

    #[test]
    fn richer_output_registration_preserves_the_raw_text_and_open_default() {
        let raw = r#"{"status":"completed","result":"ok","logs":[],"calls":[],"durationMs":1}"#;
        for name in ["codemode", "functions.codemode", "other"] {
            let block = tool(name, raw);
            let result = ToolResult::present(&block, &[], &block.arguments);
            assert_eq!(result.renderer.is_some(), name != "other");
            assert_eq!(result.prefers_open(), name != "other");
            assert_eq!(result.text, raw);
        }
        let block = tool("codemode", "Unstructured output");
        let result = ToolResult::present(&block, &[], &block.arguments);
        assert!(result.prefers_open());
        assert_eq!(result.text, "Unstructured output");
    }

    #[test]
    fn observed_diff_consumes_only_an_output_that_it_can_display() {
        let patch = "--- a/test.rs\n+++ b/test.rs\n@@ -1 +1 @@\n-old\n+new\n";
        let block = tool("edit", patch);
        let result = ToolResult::present(&block, &[], &block.arguments);
        assert!(result.prefers_open());
        assert!(result.diff.as_ref().is_some_and(ToolDiff::is_observed));
        assert!(result.text.is_empty());

        let bad_patch = "--- a/test.rs\n+++ b/test.rs\n@@ -1 +1 @@\n-old\n";
        let block = tool("edit", bad_patch);
        let result = ToolResult::present(&block, &[], &block.arguments);
        assert!(result.diff.is_none());
        assert_eq!(result.text, bad_patch);
    }

    #[test]
    fn live_images_are_separate_from_the_caption() {
        let image = json!({"type":"image","data":"fixture","mimeType":"image/png"});
        let raw = json!([{"type":"text","text":"Caption"}, image]).to_string();
        let block = tool("read", &raw);
        let result = ToolResult::present(&block, &[], &block.arguments);
        assert!(result.prefers_open());
        assert!(result.image_result);
        assert_eq!(result.live_images, [image]);
        assert_eq!(result.text, "Caption");
    }
}
