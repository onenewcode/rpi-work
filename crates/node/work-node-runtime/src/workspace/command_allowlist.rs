//! Explicit node commands supported by newer native hosts.
const TIMELINE_READS: &[&str] = &["get_message_summaries", "get_message_window"];
const SLASH_INVOCATIONS: &[&str] = &["execute_command", "invoke_package_command"];

pub(super) fn is_timeline_read(command: &str) -> bool {
    TIMELINE_READS.contains(&command)
}

pub(super) fn is_slash_invocation(command: &str) -> bool {
    SLASH_INVOCATIONS.contains(&command)
}

pub(super) fn requires_compatibility_bridge(command: &str) -> bool {
    (is_timeline_read(command) || is_slash_invocation(command))
        && !rpi_extcore::protocol::SUPPORTED_COMMANDS.contains(&command)
}

pub(super) fn allowed_commands() -> impl Iterator<Item = &'static str> {
    rpi_extcore::protocol::SUPPORTED_COMMANDS
        .iter()
        .copied()
        .chain(
            TIMELINE_READS
                .iter()
                .chain(SLASH_INVOCATIONS)
                .copied()
                .filter(|command| requires_compatibility_bridge(command)),
        )
}
