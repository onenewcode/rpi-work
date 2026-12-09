//! HTTP encoding for the node's Portal operations. Admission happens upstream.

use std::collections::HashMap;

use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use work_node_api::api::{PortalApi, PortalInstall, PortalQuery};

use super::{ApiError, typed_body};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DownloadRequest {
    project: Option<String>,
    request: PortalInstall,
}

pub(super) async fn dispatch<P: PortalApi>(
    portal: &P,
    method: &str,
    path: &[&str],
    query: &HashMap<String, String>,
    body: &Value,
    principal: Option<&str>,
) -> Result<Option<Value>, ApiError>
where
    ApiError: From<P::Error>,
{
    let value = match (method, path) {
        ("GET", ["portal", "packages"]) => json!(portal.catalog(catalog_query(query)?).await?),
        ("POST", ["portal", "install"]) => json!(portal.install(None, typed_body(body)?).await?),
        ("POST", ["projects", project, "portal", "install"]) => {
            json!(portal.install(Some(project), typed_body(body)?).await?)
        }
        ("POST", ["portal", "downloads", download]) => {
            let request: DownloadRequest = typed_body(body)?;
            let principal = require_principal(principal)?;
            json!(
                portal
                    .start_download(
                        request.project.as_deref(),
                        request.request,
                        download,
                        principal
                    )
                    .await?
            )
        }
        ("POST", ["portal", "downloads", download, "cancel"]) => {
            json!(portal.cancel_download(download, require_principal(principal)?)?)
        }
        _ => return Ok(None),
    };
    Ok(Some(value))
}

fn require_principal(principal: Option<&str>) -> Result<&str, ApiError> {
    principal.ok_or_else(|| ApiError(StatusCode::UNAUTHORIZED, "authentication required".into()))
}

fn catalog_query(query: &HashMap<String, String>) -> Result<PortalQuery, ApiError> {
    let mut fields = Map::new();
    for (key, value) in query {
        let value = if matches!(key.as_str(), "page" | "perPage") {
            json!(value.parse::<u32>().map_err(|_| ApiError(
                StatusCode::BAD_REQUEST,
                "invalid portal pagination".into()
            ))?)
        } else {
            Value::String(value.clone())
        };
        fields.insert(key.clone(), value);
    }
    typed_body(&Value::Object(fields))
}
