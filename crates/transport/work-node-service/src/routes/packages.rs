//! Wire mapping for project Package distribution. Admission happens upstream.

use serde_json::{Value, json};
use work_node_api::api::PackageDistributionApi;

use super::{ApiError, typed_body};

pub(super) async fn dispatch<P: PackageDistributionApi>(
    packages: &P,
    method: &str,
    path: &[&str],
    body: &Value,
) -> Result<Option<Value>, ApiError>
where
    ApiError: From<P::Error>,
{
    let ["projects", project, "packages", endpoint @ ..] = path else {
        return Ok(None);
    };
    let value = match (method, endpoint) {
        ("GET", []) => json!(packages.catalog(project).await?),
        ("POST", ["bundle"]) => json!(packages.bundle(project, typed_body(body)?).await?),
        ("POST", ["acquire"]) => json!(packages.acquire(project, typed_body(body)?).await?),
        ("POST", ["install"]) => json!(packages.install(project, typed_body(body)?).await?),
        _ => return Ok(None),
    };
    Ok(Some(value))
}
