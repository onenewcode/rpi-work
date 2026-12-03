//! Read-only desktop help and presentation guidance for native rpi sessions.

use rpi_plugin_sdk::{
    StableToolSchema, StbString, StepHandle, StepResult, ToolPartialCb, callbacks::free_string,
    handles::ToolHandles,
};
use serde_json::{Value, json};

const TOOL: &str = "desktop-docs";
const GUIDE: &str = include_str!("desktop-docs.md");
const MARKER: &str = "<rpi_work_desktop>";
const PROMPT: &str = "The user is working in RpiWork Desktop. For questions about the desktop itself, call desktop-docs when available and give steps using the actual controls and menu names. Explain node- or platform-dependent features conditionally. Use the user's language.\n\
    Replies render as Markdown. Use headings, lists, modest tables and fenced code as needed. Refer to verified project files as inline paths with optional line numbers, such as `src/main.rs:42`, so the user can find them in the Files pane. HTTP(S) links open in the system browser. Markdown images display as alt text and Mermaid displays as code. Use text to convey the essential result.\n\
    The current project and tools belong to the executing node. A path on that node may be remote from the desktop. Base claims about files, models and actions on observed results. Give UI steps for controls the user needs to operate. Continue ordinary coding work using the available tools and project instructions.";

static CALLS: ToolHandles<()> = ToolHandles::new();

rpi_plugin_sdk::execute_handler! {
    fn execute(_id, _params) {
        CALLS.insert(())
    }
}

extern "C" fn poll(
    handle: StepHandle,
    _partial: Option<ToolPartialCb>,
    _data: *mut std::ffi::c_void,
) -> StepResult {
    rpi_plugin_sdk::guard_or(StepResult::err(StbString::empty()), || {
        if CALLS
            .get(handle)
            .is_none_or(|call| call.cancelled.load(std::sync::atomic::Ordering::Acquire))
        {
            return StepResult::err(StbString::from_string("desktop-docs call ended".into()));
        }
        StepResult::done(StbString::from_string(
            json!({"content":[{"type":"text","text":GUIDE}]}).to_string(),
        ))
    })
}

extern "C" fn cancel(handle: StepHandle) {
    CALLS.cancel(handle);
}

extern "C" fn destroy(handle: StepHandle) {
    drop(CALLS.remove(handle));
}

fn append_guidance(event: &str) -> Option<String> {
    let event: Value = serde_json::from_str(event).ok()?;
    let base = event.get("systemPrompt")?.as_str()?;
    (!base.contains(MARKER)).then(|| format!("{base}\n\n{MARKER}\n{PROMPT}\n</rpi_work_desktop>"))
}

rpi_plugin_sdk::string_handler! {
    fn before_agent_start(event, out, _owner) {
        if let Some(prompt) = append_guidance(event) {
            out.write(json!({"systemPrompt": prompt}).to_string());
        }
        0
    }
}

rpi_plugin_sdk::export_plugin!(|api| {
    let Some(register) = api.register_tool else {
        return 1;
    };
    let schema = StableToolSchema {
        name: StbString::from_string(TOOL.into()),
        description: StbString::from_string("Read the bundled RpiWork Desktop guide for projects, conversations, drafts, attachments, approvals, review, settings, plugin installation and native dependencies, collaboration, and reply formatting. Call for help using the desktop UI and configuring plugin dependencies.".into()),
        parameters: StbString::from_string(r#"{"type":"object","properties":{},"additionalProperties":false}"#.into()),
    };
    let status = register(
        &raw const schema,
        execute,
        poll,
        cancel,
        destroy,
        free_string,
    );
    if status != 0 {
        return status;
    }
    api.register_before_agent_start.map_or(0, |register| {
        register(before_agent_start, free_string, api.user_data)
    })
});

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_desktop_guidance_once_and_keeps_the_existing_prompt() {
        let base = "User prompt\nProject instructions\nAnother extension's guidance";
        let event = json!({"systemPrompt":base, "prompt":"User message"});
        let appended = append_guidance(&event.to_string()).unwrap();
        assert!(appended.starts_with(base));
        assert!(appended.contains("desktop-docs"));
        assert_eq!(appended.matches(MARKER).count(), 1);
        assert!(append_guidance(&json!({"systemPrompt":appended}).to_string()).is_none());
        assert!(append_guidance(r#"{"prompt":"User message"}"#).is_none());
    }
}
