use serde::{Deserialize, Serialize};
use std::collections::HashSet;

use super::{NodeError, NodeErrorKind};

/// A bounded query for persisted timings keyed by native final assistant entry IDs.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunTimingsQuery {
    #[serde(default)]
    pub entry_ids: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

impl RunTimingsQuery {
    /// Match the pinned extcore query validation before sending a remote request.
    pub fn validate(&self) -> Result<(), NodeError> {
        Self::validate_entry_ids(&self.entry_ids)?;
        if self
            .cursor
            .as_ref()
            .is_some_and(|cursor| cursor.len() > 128)
        {
            return Err(NodeError::new(
                NodeErrorKind::InvalidInput,
                "run timings cursor must be at most 128 bytes",
            ));
        }
        Ok(())
    }

    pub fn validate_entry_ids(entry_ids: &[String]) -> Result<(), NodeError> {
        let mut seen = HashSet::new();
        if entry_ids.len() > 400
            || entry_ids
                .iter()
                .any(|id| id.is_empty() || id.len() > 256 || !seen.insert(id))
        {
            return Err(NodeError::new(
                NodeErrorKind::InvalidInput,
                "entryIds must contain at most 400 unique, nonempty IDs of at most 256 bytes",
            ));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTiming {
    pub final_entry_id: String,
    pub elapsed_ms: u64,
}

/// The matching timings found so far in the scan generation.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunTimingsPage {
    pub timings: Vec<RunTiming>,
    pub complete: bool,
    pub cursor: Option<String>,
    pub scanned_bytes: u64,
    pub total_bytes: u64,
}
