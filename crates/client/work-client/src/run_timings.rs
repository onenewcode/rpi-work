use crate::{ClientError, RunTiming, WorkClient, WorkspaceClient, unsupported};
use reqwest::StatusCode;
use std::collections::HashSet;
use work_core::api::{NodeError, RunTimingsPage, RunTimingsQuery};

const MAX_SCAN_PAGES: usize = 4;

impl WorkspaceClient {
    /// Read persisted elapsed times for up to 400 unique final assistant entry IDs.
    /// Returns the timings found within four bounded scan pages. A later query
    /// can continue an incomplete scan through the native service's cache.
    pub async fn run_timings(
        &self,
        session: &str,
        entry_ids: &[String],
    ) -> Result<Vec<RunTiming>, ClientError> {
        RunTimingsQuery::validate_entry_ids(entry_ids).map_err(invalid_query)?;
        let requested: HashSet<_> = entry_ids.iter().map(String::as_str).collect();
        let mut query = RunTimingsQuery {
            entry_ids: entry_ids.to_vec(),
            cursor: None,
        };
        let mut page = self.run_timings_page(session, query.clone()).await?;
        for _ in 1..MAX_SCAN_PAGES {
            if page.complete || page.timings.len() >= requested.len() {
                break;
            }
            query.cursor = Some(page.cursor.ok_or_else(|| {
                ClientError::ProtocolMismatch(
                    "incomplete run timings response has no cursor".into(),
                )
            })?);
            let scanned_bytes = page.scanned_bytes;
            page = self.run_timings_page(session, query.clone()).await?;
            if page.scanned_bytes == scanned_bytes {
                break;
            }
        }
        // Each page includes all matching records found in its scan generation.
        let mut found = HashSet::new();
        if page.scanned_bytes > page.total_bytes
            || page.timings.iter().any(|timing| {
                let id = timing.final_entry_id.as_str();
                !requested.contains(id) || !found.insert(id)
            })
        {
            return Err(ClientError::ProtocolMismatch(
                "invalid run timings response".into(),
            ));
        }
        Ok(page.timings)
    }

    pub(crate) async fn run_timings_page(
        &self,
        session: &str,
        query: RunTimingsQuery,
    ) -> Result<RunTimingsPage, ClientError> {
        match self {
            Self::Remote(client) => client.run_timings_page(session, query).await,
            #[cfg(all(not(target_arch = "wasm32"), not(target_os = "android")))]
            Self::Local(client) => Ok(client.node_owner().run_timings_page(session, query).await?),
        }
    }
}

impl WorkClient {
    pub(crate) async fn run_timings_page(
        &self,
        session: &str,
        query: RunTimingsQuery,
    ) -> Result<RunTimingsPage, ClientError> {
        query.validate().map_err(invalid_query)?;
        self.post_url(
            self.session_url(session, &["run-timings", "query"])?,
            serde_json::to_value(query)?,
        )
        .await
        .map_err(|error| match error {
            ClientError::Api {
                status: StatusCode::NOT_IMPLEMENTED | StatusCode::METHOD_NOT_ALLOWED,
                ..
            } => unsupported("run_timings", "remote session service"),
            ClientError::Api {
                status: StatusCode::NOT_FOUND,
                ref message,
            } if message != "unknown session" && message != "not found" => {
                unsupported("run_timings", "remote session service")
            }
            error => error,
        })
    }
}

fn invalid_query(error: NodeError) -> ClientError {
    ClientError::Protocol(error.message)
}
