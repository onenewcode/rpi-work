//! HTTP encoding for the node's Portal operations. Admission happens upstream.

use std::collections::HashMap;

use axum::http::StatusCode;
use serde_json::{Map, Value, json};
use work_node_api::api::{PortalApi, PortalQuery};

use super::{ApiError, typed_body};

pub(super) async fn dispatch<P: PortalApi>(
    portal: &P,
    method: &str,
    path: &[&str],
    query: &HashMap<String, String>,
    body: &Value,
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
        _ => return Ok(None),
    };
    Ok(Some(value))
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
