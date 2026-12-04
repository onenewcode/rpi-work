//! Historical assistant usage recorded by the node.

use serde::{Deserialize, Serialize};

/// Unix milliseconds, with an inclusive start and exclusive end.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageQuery {
    pub start_ms: u64,
    pub end_ms: u64,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageReport {
    /// One row per session and recorded provider/model pair.
    pub sessions: Vec<SessionUsage>,
    /// Catalogued sessions with unsupported, missing, partial, or ambiguous data.
    pub incomplete_sessions: u64,
    /// Records that could not be assigned a reliable identity or time range.
    pub skipped_records: u64,
    /// The query reached a work limit before it could finish scanning.
    pub truncated: bool,
}

/// Totals for the counted assistant records. A metric is present only when each
/// counted record supplied that metric and their sum was representable.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionUsage {
    pub session_id: String,
    pub project_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    pub requests: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cost: Option<f64>,
}
