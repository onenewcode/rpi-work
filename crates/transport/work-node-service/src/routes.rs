//! Wire adapter only. Every operation targets the supplied workspace instance.
use crate::{ServerState, security};
use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Extension, Path, Query, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use serde_json::{Value, json};
use std::{collections::HashMap, sync::Arc};
use work_node_runtime::{
    runtime::RuntimeError,
    workspace::{LocalError, WorkspaceError},
};

pub(crate) mod session_operations;
mod timeline;

pub(crate) fn router(access: Arc<crate::access::AccessState>) -> Router<Arc<ServerState>> {
    let control = access.security.is_control();
    let router = Router::new()
        .route("/.well-known/rpi-work-entry", get(hosted_entry))
        .route("/.well-known/rpi-node", get(node_discovery))
        .merge(crate::access::auth_router(access))
        .route("/api/v1/realtime", get(crate::realtime::upgrade))
        .route("/api/v1/transports", get(crate::realtime::discovery))
        .route("/api/v1/{*path}", any(dispatch))
        .fallback(assets)
        .layer(DefaultBodyLimit::max(8 * 1024 * 1024));
    if control {
        router.route(
            "/api/v1/local/plugins",
            post(dispatch_plugin).layer(DefaultBodyLimit::max(work_plugin_api::MAX_ARCHIVE_BYTES)),
        )
    } else {
        router
    }
}
async fn hosted_entry(State(state): State<Arc<ServerState>>) -> Response {
    if state.assets.is_none() && !state.web_proxy {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(json!({"version":1,"mode":"hosted","nodeId":state.node_id})).into_response()
}

async fn node_discovery(State(state): State<Arc<ServerState>>, headers: HeaderMap) -> Response {
    let Some(host) = headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let scheme = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .filter(|value| matches!(*value, "http" | "https"))
        .unwrap_or("http");
    let origin = format!("{scheme}://{host}");
    let Ok(capabilities) = state.workspace.capabilities().await else {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    };
    let epoch = state.workspace.remote_operations().owner_epoch().to_owned();
    match crate::node_discovery::document(&state.node_id, &epoch, &origin, &capabilities) {
        Ok(document) => Json(document).into_response(),
        Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
    }
}
pub(crate) struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<WorkspaceError> for ApiError {
    fn from(error: WorkspaceError) -> Self {
        // Map service errors without taking a dependency on extcore's private
        // implementation in the HTTP layer. Preserve actionable public input
        // errors but never return process paths/stderr for internal failures.
        match error {
            WorkspaceError::Runtime(RuntimeError::Unsupported {
                operation,
                protocol,
            }) => Self(
                StatusCode::NOT_IMPLEMENTED,
                format!("{operation} unsupported by {protocol}"),
            ),
            WorkspaceError::Local(LocalError::AuthoringIo(error)) => Self(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!(
                    "Authoring filesystem operation failed (OS code {:?}). Keep your unsaved text. Source/metadata candidates and pending/test recovery records are retained under .rpi/work-authoring; inspect before explicit repair, never reset or blindly replay.",
                    error.raw_os_error()
                ),
            ),
            WorkspaceError::Local(LocalError::PortalUnavailable(message)) => {
                Self(StatusCode::BAD_GATEWAY, message.into())
            }
            WorkspaceError::Local(LocalError::ProviderUnavailable(message)) => {
                Self(StatusCode::SERVICE_UNAVAILABLE, message.into())
            }
            WorkspaceError::Local(LocalError::InvalidInput(message)) => {
                Self(StatusCode::BAD_REQUEST, message)
            }
            WorkspaceError::Local(LocalError::NotFound(_)) => {
                Self(StatusCode::NOT_FOUND, "not found".into())
            }
            WorkspaceError::Local(LocalError::DuplicateProject(_)) => {
                Self(StatusCode::CONFLICT, "project already registered".into())
            }
            WorkspaceError::Local(LocalError::Unsupported(message)) => {
                Self(StatusCode::NOT_IMPLEMENTED, message)
            }
            WorkspaceError::Local(LocalError::Shutdown) => Self(
                StatusCode::SERVICE_UNAVAILABLE,
                "workspace is shutting down".into(),
            ),
            WorkspaceError::Local(LocalError::Service { kind, message }) => {
                let status = match format!("{kind:?}").as_str() {
                    "InvalidInput" => StatusCode::BAD_REQUEST,
                    "AccessDenied" => StatusCode::FORBIDDEN,
                    "NotFound" => StatusCode::NOT_FOUND,
                    "Conflict" => StatusCode::CONFLICT,
                    "Unavailable" | "HostUnavailable" => StatusCode::SERVICE_UNAVAILABLE,
                    "Unsupported" => StatusCode::NOT_IMPLEMENTED,
                    "LimitExceeded" => StatusCode::PAYLOAD_TOO_LARGE,
                    "UnsupportedContent" => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    "Timeout" => StatusCode::GATEWAY_TIMEOUT,
                    _ => StatusCode::INTERNAL_SERVER_ERROR,
                };
                Self(
                    status,
                    if status.is_server_error() {
                        "workspace operation failed".into()
                    } else {
                        message
                    },
                )
            }
            _ => Self(
                StatusCode::INTERNAL_SERVER_ERROR,
                "workspace operation failed".into(),
            ),
        }
    }
}
impl ApiError {
    pub(crate) fn into_realtime(self) -> work_node_api::api::realtime::RealtimeError {
        use work_node_api::api::realtime::RealtimeErrorCode as Code;
        // Once an owner call may have started, a timeout/internal/unavailable
        // response does not prove non-execution. Never make it safely retryable.
        crate::executor::error(match self.0.as_u16() {
            400 | 422 => Code::InvalidInput,
            401 | 403 => Code::AccessDenied,
            404 => Code::NotFound,
            501 => Code::Unsupported,
            409 => Code::Conflict,
            413 | 429 => Code::LimitExceeded,
            415 => Code::UnsupportedContent,
            _ => Code::OutcomeUnknown,
        })
    }
}
impl From<work_node_runtime::workspace::operations::OperationError> for ApiError {
    fn from(error: work_node_runtime::workspace::operations::OperationError) -> Self {
        use work_node_runtime::workspace::operations::OperationError as Error;
        let status = match error {
            Error::InvalidInput => StatusCode::BAD_REQUEST,
            Error::AccessDenied => StatusCode::FORBIDDEN,
            Error::Conflict => StatusCode::CONFLICT,
            Error::UnknownOperation => StatusCode::NOT_FOUND,
            Error::LimitExceeded => StatusCode::TOO_MANY_REQUESTS,
            Error::Unavailable => StatusCode::SERVICE_UNAVAILABLE,
        };
        Self(status, error.to_string())
    }
}
fn text<'a>(body: &'a Value, key: &str) -> Result<&'a str, ApiError> {
    body.get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, format!("missing {key}")))
}
fn typed_body<T: serde::de::DeserializeOwned>(body: &Value) -> Result<T, ApiError> {
    serde_json::from_value(body.clone()).map_err(|_| {
        ApiError(
            StatusCode::BAD_REQUEST,
            "invalid typed resource request".into(),
        )
    })
}
fn optional<'a>(body: &'a Value, key: &str) -> Option<&'a str> {
    body.get(key).and_then(Value::as_str)
}
pub(crate) struct ApiRequest {
    path: String,
    query: HashMap<String, String>,
    method: Method,
    bytes: Bytes,
    reply: tokio::sync::oneshot::Sender<Response>,
    permit: crate::access::AdmissionPermit,
    auth: Option<security::AuthLease>,
}
#[allow(clippy::too_many_arguments)] // Axum extracts request metadata before authenticated dispatch.
async fn dispatch(
    State(state): State<Arc<ServerState>>,
    auth: Option<Extension<security::AuthLease>>,
    Path(path): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    uri: Uri,
    method: Method,
    bytes: Bytes,
) -> Response {
    if matches!(method, Method::GET)
        && matches!(
            path.split('/').collect::<Vec<_>>().as_slice(),
            ["sessions", _, "message-summaries" | "message-window"]
        )
    {
        if let Err(error) = timeline::reject_duplicates(&uri) {
            return error.into_response();
        }
    }
    submit(&state, path, query, method, bytes, auth).await
}

async fn dispatch_plugin(
    State(state): State<Arc<ServerState>>,
    auth: Option<Extension<security::AuthLease>>,
    Query(query): Query<HashMap<String, String>>,
    bytes: Bytes,
) -> Response {
    submit(
        &state,
        "local/plugins".into(),
        query,
        Method::POST,
        bytes,
        auth,
    )
    .await
}

async fn submit(
    state: &Arc<ServerState>,
    path: String,
    query: HashMap<String, String>,
    method: Method,
    bytes: Bytes,
    auth: Option<Extension<security::AuthLease>>,
) -> Response {
    let auth = auth.map(|Extension(lease)| lease);
    if path != "health" && auth.is_none() {
        return security::authentication_required();
    }
    let Ok(permit) = state.admission.try_admit().await else {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    };
    let (reply, result) = tokio::sync::oneshot::channel();
    let request = ApiRequest {
        path,
        query,
        method,
        bytes,
        reply,
        permit,
        auth: auth.clone(),
    };
    let message = crate::executor::ExecutorRequest::Http(request);
    if let Some(auth) = &auth {
        if let Err(error) = crate::executor::publish_authenticated(state, auth, message).await {
            return if error.code == work_node_api::api::realtime::RealtimeErrorCode::AccessDenied {
                security::lease_failure(state, auth)
            } else {
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            };
        }
    } else if state.requests.send(message).await.is_err() {
        // Only health reaches the public execution path.
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    result
        .await
        .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
}
pub(crate) async fn execute(state: Arc<ServerState>, request: ApiRequest) {
    let ApiRequest {
        path,
        query,
        method,
        bytes,
        reply,
        permit: _permit,
        auth,
    } = request;
    if *state.shutdown.borrow() {
        let _ = reply.send(StatusCode::SERVICE_UNAVAILABLE.into_response());
        return;
    }
    if path != "health" {
        let Some(auth) = &auth else {
            let _ = reply.send(security::authentication_required());
            return;
        };
        // Grant execution before creating the owner future. Revocation after
        // this point does not roll back or cancel already-started work.
        if state
            .security
            .while_authorized(auth, &state.sharing, || ())
            .await
            .is_none()
        {
            let _ = reply.send(security::lease_failure(&state, auth));
            return;
        }
    }
    let response = perform(state.clone(), path, query, method, bytes, auth.clone())
        .await
        .unwrap_or_else(IntoResponse::into_response);
    if let Some(auth) = &auth {
        let mut outgoing = Some((reply, response));
        state
            .security
            .while_authorized(auth, &state.sharing, || {
                if let Some((reply, response)) = outgoing.take() {
                    let _ = reply.send(response);
                }
            })
            .await;
        if let Some((reply, _)) = outgoing.take() {
            let _ = reply.send(security::lease_failure(&state, auth));
        }
    } else {
        let _ = reply.send(response);
    }
}
#[allow(clippy::too_many_lines)] // Explicit protocol mapping; no backend ownership here.
async fn perform(
    state: Arc<ServerState>,
    path: String,
    query: HashMap<String, String>,
    method: Method,
    bytes: Bytes,
    auth: Option<security::AuthLease>,
) -> Result<Response, ApiError> {
    if method == Method::POST && path == "local/plugins" {
        if !state.security.is_control() {
            return Err(ApiError(StatusCode::NOT_FOUND, "not found".into()));
        }
        let version = query
            .get("workVersion")
            .filter(|version| version.len() <= 64)
            .ok_or_else(|| ApiError(StatusCode::BAD_REQUEST, "missing Work version".into()))?
            .clone();
        let archive =
            tokio::task::spawn_blocking(move || work_plugin_api::Archive::parse(&bytes, &version))
                .await
                .map_err(|_| {
                    ApiError(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "plugin archive worker failed".into(),
                    )
                })?
                .map_err(|error| ApiError(StatusCode::BAD_REQUEST, error))?;
        return Ok(Json(
            state
                .workspace
                .install_local_plugin_resources(Arc::new(archive))
                .await?,
        )
        .into_response());
    }
    let parts: Vec<_> = path.split('/').collect();
    let w = &state.workspace;
    if let ("POST", ["sessions", id, "run-timings", "query"]) = (method.as_str(), parts.as_slice())
    {
        let request: work_node_api::api::RunTimingsQuery = serde_json::from_slice(&bytes)
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid run timings query".into()))?;
        let page = w.run_timings_page(id, request).await?;
        return Ok(([(header::CACHE_CONTROL, "no-store")], Json(page)).into_response());
    }
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)
            .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid JSON".into()))?
    };
    let path_query = query.get("path").map_or("", String::as_str);
    let value = match (method.as_str(), parts.as_slice()) {
        ("POST", ["local", "control-session"]) if state.security.is_control() => {
            json!({"sessionId":w.control_session().await?})
        }
        ("POST", ["local", "project-directory"]) if state.security.is_control() => {
            json!({"project":w.create_project_directory(text(&body,"name")?, std::path::Path::new(text(&body,"path")?), body["initGit"].as_bool().unwrap_or(false)).await?})
        }
        ("POST", ["local", "projects", id, "file"]) if state.security.is_control() => {
            w.save_project_file(id, typed_body(&body)?).await?;
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        ("GET", ["local", "projects", id, "git"]) if state.security.is_control() => {
            json!(w.project_git(id).await?)
        }
        ("POST", ["local", "projects", id, "git", "action"]) if state.security.is_control() => {
            json!(w.project_git_action(id, typed_body(&body)?).await?)
        }
        ("POST", ["local", "projects", id, "git", "draft"]) if state.security.is_control() => {
            #[derive(serde::Deserialize)]
            struct DraftRequest {
                model: Option<(String, String)>,
            }
            let request: DraftRequest = typed_body(&body)?;
            json!(w.project_git_draft(id, request.model).await?)
        }
        ("GET", ["health"]) => {
            let enabled = state.sharing.enabled();
            let mut health = json!({"ok":true,"service":"rpi-work-desktop","version":env!("CARGO_PKG_VERSION"),"protocol":"rpi","nodeId":state.node_id,"sharingEnabled":enabled});
            if enabled && let Some(name) = state.discovery_name.get() {
                health["deviceName"] = name.into();
            }
            health
        }
        ("POST", ["tts"]) => {
            let text = text(&body, "text")?.trim();
            let voice = optional(&body, "voice").unwrap_or("zh-CN-XiaoxiaoNeural");
            if text.is_empty() || text.chars().count() > 12_000 {
                return Err(ApiError(StatusCode::BAD_REQUEST, "invalid TTS text".into()));
            }
            if voice.is_empty()
                || voice.len() > 96
                || !voice
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "invalid TTS voice".into(),
                ));
            }
            let (text, voice) = (text.to_owned(), voice.to_owned());
            return match tokio::task::spawn_blocking(move || rpi_tts::synthesize(&text, &voice))
                .await
            {
                Ok(Ok(audio)) => Ok((
                    [
                        (header::CONTENT_TYPE, "audio/mpeg"),
                        (header::CACHE_CONTROL, "no-store"),
                    ],
                    audio,
                )
                    .into_response()),
                Ok(Err(error)) => {
                    eprintln!("rpi-work: TTS synthesis failed: {error}");
                    Err(ApiError(
                        StatusCode::BAD_GATEWAY,
                        "TTS synthesis failed".into(),
                    ))
                }
                Err(_) => Err(ApiError(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "TTS worker failed".into(),
                )),
            };
        }
        ("GET", ["capabilities"]) => {
            serde_json::to_value(w.capabilities().await?).unwrap_or(Value::Null)
        }
        ("GET", ["realtime", "operations", epoch, id]) => {
            let lease = auth.as_ref().ok_or_else(|| {
                ApiError(StatusCode::UNAUTHORIZED, "authentication required".into())
            })?;
            let reference = work_node_api::api::realtime::OperationRef {
                owner_epoch: (*epoch).into(),
                operation_id: (*id).into(),
            };
            reference.validate().map_err(|_| {
                ApiError(
                    StatusCode::BAD_REQUEST,
                    "invalid operation reference".into(),
                )
            })?;
            json!(
                w.remote_operations()
                    .status(lease.principal(), &reference)?
            )
        }
        ("GET", ["components"]) => json!(w.component_catalog()?),
        ("POST", ["components"]) => json!(w.component_install(typed_body(&body)?)?),
        ("GET", ["components", id, "panels", panel]) => {
            json!({"html":w.component_panel(id, panel)?})
        }
        ("POST", ["components", id, "call"]) => {
            json!(w.component_call(id, typed_body(&body)?, state.security.is_control())?)
        }
        ("DELETE", ["components", id]) => {
            w.component_remove(id)?;
            json!({"ok":true})
        }
        ("GET", ["providers"]) => json!(w.provider_catalog().await?),
        ("GET", ["providers", "available"]) => json!(w.provider_available().await?),
        ("POST", ["providers"]) => {
            let request: work_node_api::api::ProviderMutation = typed_body(&body)?;
            json!(w.provider_mutate(request).await?)
        }
        ("GET", ["providers", "install-extension"]) => {
            json!({"installed":w.provider_extension_installed().await?})
        }
        ("POST", ["providers", "install-extension"]) => {
            json!(w.provider_extension_install(typed_body(&body)?).await?)
        }
        ("POST", ["providers", "subscription", "start"]) => {
            json!(w.provider_subscription_start(typed_body(&body)?).await?)
        }
        ("POST", ["providers", "subscription", "exchange"]) => {
            json!(w.provider_subscription_exchange(typed_body(&body)?).await?)
        }
        ("POST", ["providers", "subscription", "cancel"]) => {
            w.provider_subscription_cancel(typed_body(&body)?).await;
            json!({"ok":true})
        }
        ("POST", ["providers", "release-idle-hosts"]) => {
            // Explicit empty object only; no session/project/path selectors.
            if !body.as_object().is_some_and(serde_json::Map::is_empty) {
                return Err(ApiError(
                    StatusCode::BAD_REQUEST,
                    "expected empty object".into(),
                ));
            }
            json!(w.provider_release_hosts().await?)
        }
        ("GET", ["projects"]) => json!({"projects":w.projects().await?}),
        ("POST", ["projects"]) => {
            json!({"project":w.create_project(text(&body,"name")?,optional(&body,"path"),body["initGit"].as_bool().unwrap_or(false)).await?})
        }
        ("GET", ["project-folders"]) => json!(w.project_folders(path_query).await?),
        ("DELETE", ["projects", id]) => {
            w.remove_project(id).await?;
            json!({"ok":true})
        }
        ("POST", ["projects", id, "rename"]) => {
            json!({"project":w.rename_project(id,text(&body,"name")?).await?})
        }
        ("GET", ["projects", id, "files"])
            if query.contains_key("page") || query.contains_key("cursor") =>
        {
            if query.get("page").map(String::as_str) != Some("1") {
                return Err(ApiError(StatusCode::BAD_REQUEST, "expected page=1".into()));
            }
            json!(
                w.files_page(id, path_query, query.get("cursor").map(String::as_str))
                    .await?
            )
        }
        ("GET", ["projects", id, "files"]) => json!(w.files(id, path_query).await?),
        ("GET", ["projects", id, "file"]) => json!(w.file(id, path_query).await?),
        ("GET", ["projects", id, "image"]) => {
            let image = w.image(id, path_query).await?;
            return Ok((
                [
                    (header::CONTENT_TYPE, image.media_type.as_str()),
                    (header::CACHE_CONTROL, "no-store"),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                ],
                image.bytes,
            )
                .into_response());
        }
        ("GET", ["projects", id, "git", "status"]) => json!(w.git_status(id).await?),
        ("GET", ["projects", id, "git", "diff"]) => json!(
            w.diff(
                id,
                path_query,
                query.get("staged").is_some_and(|s| s == "true")
            )
            .await?
        ),
        ("GET", ["portal", "packages"]) => {
            let mut fields = serde_json::Map::new();
            for (key, value) in &query {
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
            json!(
                w.portal_packages(typed_body(&Value::Object(fields))?)
                    .await?
            )
        }
        ("POST", ["portal", "install"]) => {
            json!(w.portal_install_global(typed_body(&body)?).await?)
        }
        ("GET", ["native-resources"]) => json!(w.native_global_catalog().await?),
        ("POST", ["projects", id, "portal", "install"]) => {
            json!(w.portal_install(id, typed_body(&body)?).await?)
        }
        ("GET", ["projects", id, "packages"]) => json!(w.package_catalog(id).await?),
        ("POST", ["projects", id, "packages", "bundle"]) => {
            json!(w.package_bundle(id, typed_body(&body)?).await?)
        }
        ("POST", ["projects", id, "packages", "acquire"]) => {
            json!(w.package_acquire(id, typed_body(&body)?).await?)
        }
        ("POST", ["projects", id, "packages", "install"]) => {
            json!(w.package_install(id, typed_body(&body)?).await?)
        }
        ("GET", ["projects", id, "native-resources"]) => json!(w.native_catalog(id).await?),
        ("GET", ["projects", id, "native-resources", reference, "references"]) => {
            json!(w.native_resource_references(id, reference).await?)
        }
        ("GET", ["projects", id, "native-resource-config"]) => {
            json!(w.native_project_resources(id).await?)
        }
        ("POST", ["projects", id, "native-resource-config"]) => {
            json!(w.native_apply_project(id, typed_body(&body)?).await?)
        }
        ("POST", ["projects", id, "native-resources"]) => {
            json!(w.native_manage(id, typed_body(&body)?).await?)
        }
        ("POST", ["projects", id, "resource-sessions"]) => {
            json!({"sessionId":w.native_create(id, typed_body(&body)?).await?})
        }
        ("POST", ["projects", id, "release-idle-resource-hosts"]) => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Release {
                scope: work_node_api::api::NativeScope,
            }
            let request: Release = typed_body(&body)?;
            json!(w.native_release(id, request.scope).await?)
        }
        ("POST", ["projects", id, "authoring"]) => {
            json!(w.authoring(id, typed_body(&body)?).await?)
        }
        ("GET", ["sessions", id, "resources"]) => json!(w.native_session_resources(id).await?),
        ("POST", ["sessions", id, "resources"]) => {
            json!(w.native_apply(id, typed_body(&body)?).await?)
        }
        ("POST", ["sessions", id, "saved-resource-history"]) => {
            #[derive(serde::Deserialize)]
            #[serde(deny_unknown_fields)]
            struct History {
                cursor: Option<String>,
            }
            let request: History = typed_body(&body)?;
            json!(w.native_saved_history(id, request.cursor).await?)
        }
        ("GET", ["agent-backends"]) => json!({"backends":w.agent_backends().await?}),
        ("GET", ["sessions", id, "agent-binding"]) => json!(w.session_agent_binding(id).await?),
        ("GET", ["sessions", id, "access"]) => json!(w.session_access(id).await?),
        ("GET", ["sessions", id, "slash-commands"]) => json!(w.session_slash_commands(id).await?),
        ("GET", ["sessions", id, "message-summaries"]) => {
            w.command_data::<Value>(
                id,
                "get_message_summaries",
                timeline::parameters(&query, false)?,
            )
            .await?
        }
        ("GET", ["sessions", id, "message-window"]) => {
            w.command_data::<Value>(
                id,
                "get_message_window",
                timeline::parameters(&query, true)?,
            )
            .await?
        }
        ("POST", ["sessions", id, "tool-program", "children", "query"]) => {
            w.tool_program_children(id, body).await?
        }
        ("POST", ["sessions", id, "tool-program", "phases", "query"]) => {
            w.tool_program_phases(id, body).await?
        }
        ("POST", ["sessions", id, "tool-program", "body", "query"]) => {
            w.tool_program_body(id, body).await?
        }
        ("POST", ["sessions", id, "tool-program", "snapshot"]) => {
            w.tool_program_snapshot(id, body).await?
        }
        ("POST", ["sessions", id, "dialogs"]) => {
            use work_node_api::api::realtime::RealtimeOperationKind as Kind;
            let kind = if body.get("cancelled") == Some(&Value::Bool(true)) {
                Kind::CancelDialog
            } else {
                Kind::DialogResponse
            };
            session_operations::perform(w, id, kind, &body).await?
        }
        ("GET", ["sessions", id, "configuration"]) => json!(w.session_configuration(id).await?),
        ("POST", ["sessions", id, "configuration"]) => {
            session_operations::perform(
                w,
                id,
                work_node_api::api::realtime::RealtimeOperationKind::SetConfiguration,
                &body,
            )
            .await?
        }
        ("POST", ["usage", "query"]) => json!(w.usage_query(typed_body(&body)?).await?),
        ("GET", ["sessions"]) => json!({"sessions":w.sessions().await?}),
        ("POST", ["sessions"]) => {
            json!({"sessionId":w.create_session_with_backend(optional(&body,"projectId"),optional(&body,"backend").unwrap_or("rpi")).await?})
        }
        ("GET", ["sessions", id]) => json!(w.get_session(id).await?),
        ("DELETE", ["sessions", id]) => {
            w.delete_session(id).await?;
            json!({"ok":true})
        }
        ("POST", ["sessions", id, "open"]) => json!(w.open_session(id).await?),
        ("POST", ["sessions", id, "rename"]) => {
            json!(w.rename_session(id, text(&body, "title")?).await?)
        }
        ("POST", ["sessions", id, "metadata"]) => json!(
            w.session_preferences(id, body["archived"].as_bool(), body["pinned"].as_bool())
                .await?
        ),
        ("POST", ["sessions", id, "fork"]) => json!(
            w.fork_session(id, optional(&body, "entryId"), optional(&body, "title"))
                .await?
        ),
        ("POST", ["sessions", id, "clone"]) => {
            json!(w.clone_session(id, optional(&body, "title")).await?)
        }
        ("GET", ["sessions", id, "snapshot"]) => json!(if let Some(limit) = query.get("limit") {
            w.snapshot_with_limit(
                id,
                limit
                    .parse()
                    .map_err(|_| ApiError(StatusCode::BAD_REQUEST, "invalid limit".into()))?,
            )
            .await?
        } else {
            w.snapshot(id).await?
        }),
        ("POST", ["sessions", id, "commands"]) => {
            session_operations::perform(
                w,
                id,
                work_node_api::api::realtime::RealtimeOperationKind::SessionCommand,
                &body,
            )
            .await?
        }
        ("POST", ["auth", "refresh"]) => w.refresh_auth(text(&body, "provider")?).await?,
        _ => {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                "unknown API endpoint".into(),
            ));
        }
    };
    let mut response = Json(value).into_response();
    if matches!(
        (method.as_str(), parts.as_slice()),
        (
            "GET",
            ["sessions"]
                | ["projects", _, "files"]
                | ["projects", _, "git", "diff" | "status"]
                | ["providers", "available" | "install-extension"]
        ) | (_, ["sessions", _, "configuration" | "access" | "dialogs"])
            | (
                "POST",
                ["providers", "subscription", _] | ["usage", "query"]
            )
    ) {
        response
            .headers_mut()
            .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    }
    Ok(response)
}
async fn assets(State(state): State<Arc<ServerState>>, method: Method, uri: Uri) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }
    let Some(root) = &state.assets else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let path = uri.path().trim_start_matches('/');
    if path
        .split('/')
        .any(|p| p == ".." || p.contains([char::from(92), ':', '%']))
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let selected = if path.is_empty() {
        root.join("index.html")
    } else {
        root.join(path)
    };
    let selected = if selected.is_file() {
        selected
    } else if !path.contains('.') {
        root.join("index.html")
    } else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(file) = selected.canonicalize() else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !file.starts_with(root) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mime = match file.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript",
        "css" => "text/css",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        _ => "application/octet-stream",
    };
    let is_entry = file
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name == "index.html");
    let cache_control = if is_entry || path == "build.json" {
        "no-cache, must-revalidate"
    } else if path.starts_with("releases/") {
        // Release assets are content-addressed by the Web build and can remain
        // cached across restarts and deployments.
        "public, max-age=31536000, immutable"
    } else {
        // Compatibility copies at the bundle root retain a short TTL because
        // their names are stable and may be replaced by an older deployment.
        "public, max-age=300, must-revalidate"
    };
    match tokio::fs::read(file).await {
        Ok(bytes) => (
            [
                (header::CACHE_CONTROL, cache_control),
                (header::CONTENT_TYPE, mime),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ],
            if method == Method::HEAD {
                vec![]
            } else {
                bytes
            },
        )
            .into_response(),
        Err(_) => StatusCode::NOT_FOUND.into_response(),
    }
}
