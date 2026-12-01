//! Desktop HTTP checks for an explicitly supplied provider endpoint and key.

use std::{collections::HashSet, time::Duration};

use reqwest::{
    Client, Response, StatusCode, Url,
    header::{ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderName, HeaderValue},
    redirect, retry,
};
use serde_json::{Value, json};
use work_core::api::ProviderApi;

const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const INVALID_ENDPOINT: &str = "请输入不含凭据、查询或片段的 HTTP(S) 服务地址。";
const INVALID_KEY: &str = "请输入有效的 API 密钥。";
const INVALID_MODEL: &str = "请输入有效的模型 ID。";
const INVALID_RESPONSE: &str = "供应商返回了无效的协议响应。";
const LARGE_RESPONSE: &str = "供应商响应超出大小限制。";
const API_ROOT_HINT: &str = "请填写供应商的 API 根地址（例如以 /v1 结尾），并核对所选 API 协议。";

pub(super) enum Request {
    Models,
    Test(String),
}

pub(super) enum Output {
    Models(Vec<String>),
    Tested,
}

pub(super) async fn run(
    api: ProviderApi,
    base_url: String,
    key: String,
    request: Request,
) -> Result<Output, String> {
    let credential = (!key.is_empty())
        .then(|| credential_header(api, &key))
        .transpose()?;
    let (suffix, body) = match &request {
        Request::Models => ("models", None),
        Request::Test(model) => {
            if !valid_model_id(model, &key) {
                return Err(INVALID_MODEL.into());
            }
            let (suffix, body) = generation_request(api, model);
            (suffix, Some(body))
        }
    };
    let url = endpoint(api, &base_url, suffix)?;
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .referer(false)
        .no_proxy()
        .retry(retry::never())
        .no_gzip()
        .no_brotli()
        .no_zstd()
        .no_deflate()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(transport_error)?;
    let build = |body: Option<&Value>| {
        let mut builder = match body {
            Some(body) => client.post(url.clone()).json(body),
            None => client.get(url.clone()),
        };
        if api == ProviderApi::AnthropicMessages {
            builder = builder.header("anthropic-version", "2023-06-01");
        }
        if let Some((header, credential)) = &credential {
            builder = builder.header(header.clone(), credential.clone());
        }
        builder.header(ACCEPT, "application/json")
    };
    let mut response = build(body.as_ref()).send().await.map_err(transport_error)?;
    if api == ProviderApi::OpenaiCompletions
        && matches!(
            response.status(),
            StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY
        )
        && let Some(mut body) = body
        && let Some(object) = body.as_object_mut()
        && let Some(limit) = object.remove("max_completion_tokens")
    {
        object.insert("max_tokens".into(), limit);
        response = build(Some(&body)).send().await.map_err(transport_error)?;
    }
    let status = response.status();
    if !status.is_success() {
        return Err(status_error(status, &request, credential.is_some()));
    }
    if response
        .headers()
        .get(CONTENT_TYPE)
        .is_some_and(|content_type| {
            content_type
                .to_str()
                .ok()
                .and_then(|value| value.split(';').next())
                .is_some_and(|media_type| media_type.trim().eq_ignore_ascii_case("text/html"))
        })
    {
        return Err(format!(
            "供应商返回了网页（HTTP {}）。{API_ROOT_HINT}",
            status.as_u16()
        ));
    }
    let value = read_response(response).await?;
    if !value["error"].is_null() {
        return Err(INVALID_RESPONSE.into());
    }
    match request {
        Request::Models => Ok(Output::Models(model_ids(&value, &key)?)),
        Request::Test(_) if valid_generation(api, &value) => Ok(Output::Tested),
        Request::Test(_) => Err(INVALID_RESPONSE.into()),
    }
}

fn endpoint(api: ProviderApi, base_url: &str, suffix: &str) -> Result<Url, &'static str> {
    let (scheme, rest) = base_url.split_once("://").ok_or(INVALID_ENDPOINT)?;
    let authority = rest.split('/').next().unwrap_or_default();
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || base_url.len() > 2048
        || authority.is_empty()
        || authority.contains('@')
        || base_url.contains(['\\', '?', '#'])
        || base_url
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(INVALID_ENDPOINT);
    }
    let mut url = Url::parse(base_url).map_err(|_| INVALID_ENDPOINT)?;
    let path = url.path().trim_end_matches('/');
    let path = if path.is_empty() && api == ProviderApi::AnthropicMessages {
        "/v1"
    } else {
        path
    };
    url.set_path(&format!("{path}/{suffix}"));
    Ok(url)
}

fn credential_header(
    api: ProviderApi,
    key: &str,
) -> Result<(HeaderName, HeaderValue), &'static str> {
    if key.is_empty() || key.chars().any(|ch| ch.is_control() || ch.is_whitespace()) {
        return Err(INVALID_KEY);
    }
    let (name, value) = match api {
        ProviderApi::AnthropicMessages => (
            HeaderName::from_static("x-api-key"),
            HeaderValue::from_str(key),
        ),
        _ => (
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {key}")),
        ),
    };
    let mut value = value.map_err(|_| INVALID_KEY)?;
    value.set_sensitive(true);
    Ok((name, value))
}

fn status_error(status: StatusCode, request: &Request, sent_key: bool) -> String {
    let hint = match status {
        status if status.is_redirection() => {
            return format!(
                "供应商返回了重定向（HTTP {}）。{API_ROOT_HINT}",
                status.as_u16()
            );
        }
        StatusCode::UNAUTHORIZED if !sent_key => "请在当前表单中填写用于本次测试的 API 密钥。",
        StatusCode::UNAUTHORIZED => "请核对 API 密钥和所选 API 协议。",
        StatusCode::FORBIDDEN => "请核对密钥的接口和模型访问权限。",
        StatusCode::NOT_FOUND if matches!(request, Request::Test(_)) => {
            "请核对 API 根地址、所选协议和模型 ID。"
        }
        StatusCode::NOT_FOUND => API_ROOT_HINT,
        StatusCode::TOO_MANY_REQUESTS => "请核对供应商的限流和额度。",
        _ => "",
    };
    format!("供应商返回 HTTP {}。{hint}", status.as_u16())
}

fn transport_error(error: reqwest::Error) -> String {
    if error.is_timeout() {
        "供应商请求超时。".into()
    } else {
        "供应商请求失败。".into()
    }
}

async fn read_response(mut response: Response) -> Result<Value, String> {
    if response
        .content_length()
        .is_some_and(|size| size > MAX_RESPONSE_BYTES as u64)
    {
        return Err(LARGE_RESPONSE.into());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
        if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
            return Err(LARGE_RESPONSE.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| INVALID_RESPONSE.into())
}

fn valid_model_id(id: &str, key: &str) -> bool {
    !id.is_empty()
        && id.len() <= 200
        && id.trim() == id
        && !id.chars().any(|ch| {
            ch.is_control()
                || matches!(ch, '\u{061c}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        && (key.is_empty() || !id.contains(key))
}

fn model_ids(value: &Value, key: &str) -> Result<Vec<String>, &'static str> {
    let data = value["data"].as_array().ok_or(INVALID_RESPONSE)?;
    let mut seen = HashSet::new();
    Ok(data
        .iter()
        .filter_map(|entry| entry["id"].as_str())
        .filter(|id| valid_model_id(id, key) && seen.insert(*id))
        .map(str::to_owned)
        .collect())
}

fn generation_request(api: ProviderApi, model: &str) -> (&'static str, Value) {
    let prompt = "Reply with OK.";
    let messages = json!([{ "role": "user", "content": prompt }]);
    match api {
        ProviderApi::OpenaiCompletions => (
            "chat/completions",
            json!({ "model": model, "messages": messages, "max_completion_tokens": 32, "stream": false }),
        ),
        ProviderApi::OpenaiResponses => (
            "responses",
            json!({ "model": model, "input": prompt, "max_output_tokens": 32, "stream": false, "store": false }),
        ),
        ProviderApi::AnthropicMessages => (
            "messages",
            json!({ "model": model, "messages": messages, "max_tokens": 16, "stream": false }),
        ),
    }
}

fn valid_generation(api: ProviderApi, value: &Value) -> bool {
    match api {
        ProviderApi::OpenaiCompletions => value["choices"].as_array().is_some_and(|choices| {
            choices.iter().any(|choice| {
                let message = &choice["message"];
                message["role"] == "assistant"
                    && (message["content"].is_string()
                        || message["refusal"].is_string()
                        || (choice["finish_reason"] == "length" && message["content"].is_null()))
            })
        }),
        ProviderApi::OpenaiResponses => {
            if value["object"] != "response" {
                return false;
            }
            let Some(output) = value["output"].as_array() else {
                return false;
            };
            match value["status"].as_str() {
                Some("completed") => output.iter().any(|item| {
                    item["type"] == "message"
                        && item["role"] == "assistant"
                        && item["content"].as_array().is_some_and(|content| {
                            content.iter().any(|block| match block["type"].as_str() {
                                Some("output_text") => block["text"].is_string(),
                                Some("refusal") => block["refusal"].is_string(),
                                _ => false,
                            })
                        })
                }),
                // Reasoning can consume the entire output budget before any text is emitted.
                Some("incomplete") => value["incomplete_details"]["reason"] == "max_output_tokens",
                _ => false,
            }
        }
        ProviderApi::AnthropicMessages => {
            value["type"] == "message"
                && value["role"] == "assistant"
                && value["content"].as_array().is_some_and(|content| {
                    content
                        .iter()
                        .any(|block| block["type"] == "text" && block["text"].is_string())
                })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::future::Future;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
        runtime::Builder,
        time::timeout,
    };

    const KEY: &str = "loopback";

    fn with_runtime(test: impl Future<Output = ()>) {
        Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async { timeout(Duration::from_secs(5), test).await.unwrap() });
    }

    async fn read_request(stream: &mut TcpStream) -> (String, Option<Value>) {
        let mut bytes = Vec::new();
        let mut buffer = [0; 2048];
        loop {
            let read = stream.read(&mut buffer).await.unwrap();
            assert!(read > 0 && bytes.len() + read <= 4096);
            bytes.extend_from_slice(&buffer[..read]);
            let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
                continue;
            };
            let headers = std::str::from_utf8(&bytes[..end]).unwrap();
            let length = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: "))
                .map_or(0, |length| length.parse::<usize>().unwrap());
            if bytes.len() >= end + 4 + length {
                let body = (length > 0).then(|| serde_json::from_slice(&bytes[end + 4..]).unwrap());
                return (headers.into(), body);
            }
        }
    }

    async fn exchange(
        api: ProviderApi,
        base_path: &str,
        request: Request,
        response: String,
    ) -> (Result<Output, String>, String, Option<Value>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}{base_path}", listener.local_addr().unwrap());
        let server = async {
            let (mut stream, _) = listener.accept().await.unwrap();
            let wire = read_request(&mut stream).await;
            // The client can close early when a response exceeds its byte limit.
            let _ = stream.write_all(response.as_bytes()).await;
            wire
        };
        let (result, (headers, body)) =
            tokio::join!(run(api, base_url, KEY.into(), request), server);
        (result, headers, body)
    }

    fn http_response(status: &str, extra_headers: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra_headers}\r\n{body}",
            body.len()
        )
    }

    fn assert_auth(api: ProviderApi, headers: &str) {
        let carrying_key: Vec<_> = headers.lines().filter(|line| line.contains(KEY)).collect();
        let expected = match api {
            ProviderApi::AnthropicMessages => {
                assert!(
                    headers
                        .lines()
                        .any(|line| line == "anthropic-version: 2023-06-01")
                );
                format!("x-api-key: {KEY}")
            }
            _ => {
                assert!(!headers.contains("anthropic-version:"));
                format!("authorization: Bearer {KEY}")
            }
        };
        assert!(carrying_key == [expected.as_str()]);
    }

    #[test]
    fn endpoints_preserve_prefixes_and_require_explicit_http_authority() {
        let anthropic = ProviderApi::AnthropicMessages;
        let openai = ProviderApi::OpenaiCompletions;
        assert_eq!(
            endpoint(anthropic, "https://fixture.invalid", "models")
                .unwrap()
                .path(),
            "/v1/models"
        );
        assert_eq!(
            endpoint(openai, "https://fixture.invalid", "models")
                .unwrap()
                .path(),
            "/models"
        );
        assert_eq!(
            endpoint(
                anthropic,
                "https://fixture.invalid/reverse%2Fproxy/v1/",
                "messages"
            )
            .unwrap()
            .path(),
            "/reverse%2Fproxy/v1/messages"
        );
        for invalid in [
            "",
            "fixture.invalid/v1",
            "file://fixture.invalid/v1",
            "http:fixture.invalid://v1",
            "http:///fixture.invalid",
            "https://@fixture.invalid",
            "https://user@fixture.invalid",
            "https://fixture.invalid?",
            "https://fixture.invalid#",
            "https://fixture.invalid\\other",
            "https://fixture.invalid/\n/v1",
        ] {
            assert_eq!(
                endpoint(anthropic, invalid, "models"),
                Err(INVALID_ENDPOINT)
            );
        }
    }

    #[test]
    fn lists_models_and_filters_unusable_or_credential_bearing_ids() {
        with_runtime(async {
            let reply = json!({ "data": [
                { "id": "vendor/first", "display_name": KEY },
                { "id": format!("echo-{KEY}") },
                { "id": "bad\ncontrol" },
                { "id": "bad\u{202e}direction" },
                { "id": " padded " },
                { "id": "x".repeat(201) },
                { "id": "vendor/first" },
                { "id": "vendor/second" }
            ] });
            for (api, base_path, path) in [
                (
                    ProviderApi::OpenaiResponses,
                    "/gateway/v1/",
                    "/gateway/v1/models",
                ),
                (ProviderApi::AnthropicMessages, "", "/v1/models"),
            ] {
                let response = http_response("200 OK", "", &reply.to_string());
                let (result, headers, body) =
                    exchange(api, base_path, Request::Models, response).await;
                let Ok(Output::Models(ids)) = result else {
                    panic!("model list check failed")
                };
                assert_eq!(ids, ["vendor/first", "vendor/second"]);
                assert_eq!(
                    headers.lines().next().unwrap(),
                    format!("GET {path} HTTP/1.1")
                );
                assert_auth(api, &headers);
                assert!(body.is_none());
            }
        });
    }

    #[test]
    fn sends_generation_for_each_protocol_and_returns_only_success() {
        with_runtime(async {
            for (api, path, limit, reply) in [
                (
                    ProviderApi::OpenaiCompletions,
                    "/gateway/v1/chat/completions",
                    "max_completion_tokens",
                    json!({
                        "choices": [{ "message": { "role": "assistant", "content": KEY } }]
                    }),
                ),
                (
                    ProviderApi::OpenaiResponses,
                    "/gateway/v1/responses",
                    "max_output_tokens",
                    json!({
                        "object": "response", "status": "completed", "error": null,
                        "output": [{ "type": "message", "role": "assistant", "content": [{ "type": "output_text", "text": KEY }] }]
                    }),
                ),
                (
                    ProviderApi::AnthropicMessages,
                    "/gateway/v1/messages",
                    "max_tokens",
                    json!({
                        "type": "message", "role": "assistant", "content": [{ "type": "text", "text": KEY }]
                    }),
                ),
            ] {
                let response = http_response("200 OK", "", &reply.to_string());
                let (result, headers, body) = exchange(
                    api,
                    "/gateway/v1/",
                    Request::Test("fixture-model".into()),
                    response,
                )
                .await;
                assert!(matches!(result, Ok(Output::Tested)));
                assert_eq!(
                    headers.lines().next().unwrap(),
                    format!("POST {path} HTTP/1.1")
                );
                assert_auth(api, &headers);
                let body = body.unwrap();
                assert_eq!(body["model"], "fixture-model");
                assert_eq!(body["stream"], false);
                let prompt = if api == ProviderApi::OpenaiResponses {
                    assert_eq!(body["store"], false);
                    &body["input"]
                } else {
                    assert_eq!(body["messages"][0]["role"], "user");
                    &body["messages"][0]["content"]
                };
                assert_eq!(prompt, "Reply with OK.");
                assert!(matches!(body[limit].as_u64(), Some(1..=32)));
                assert!(!body.to_string().contains(KEY));
            }
        });
    }

    #[test]
    fn reports_safe_http_and_protocol_errors() {
        with_runtime(async {
            let api = ProviderApi::OpenaiCompletions;
            for (status, body, expected) in [
                (
                    "401 Unauthorized",
                    KEY.to_owned(),
                    "供应商返回 HTTP 401。请核对 API 密钥和所选 API 协议。",
                ),
                (
                    "404 Not Found",
                    KEY.to_owned(),
                    "供应商返回 HTTP 404。请核对 API 根地址、所选协议和模型 ID。",
                ),
                (
                    "200 OK",
                    json!({ "error": { "message": KEY } }).to_string(),
                    INVALID_RESPONSE,
                ),
                (
                    "200 OK",
                    json!({ "data": [{ "id": KEY }] }).to_string(),
                    INVALID_RESPONSE,
                ),
                ("200 OK", KEY.to_owned(), INVALID_RESPONSE),
            ] {
                let response = http_response(status, "", &body);
                let (result, _, _) =
                    exchange(api, "/v1", Request::Test("fixture-model".into()), response).await;
                assert_eq!(result.err().as_deref(), Some(expected));
            }
            let result = run(
                api,
                "http://127.0.0.1:1".into(),
                KEY.into(),
                Request::Test(KEY.into()),
            )
            .await;
            assert_eq!(result.err().as_deref(), Some(INVALID_MODEL));
        });
    }

    #[test]
    fn tests_an_openai_compatible_endpoint_without_a_key_and_retries_legacy_token_limit() {
        with_runtime(async {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let url = format!("http://{}/v1", listener.local_addr().unwrap());
            let service = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let (headers, body) = read_request(&mut stream).await;
                assert!(!headers.contains("authorization:"));
                assert_eq!(body.unwrap()["max_completion_tokens"], 32);
                stream
                    .write_all(
                        http_response("400 Bad Request", "connection: close\r\n", "{}").as_bytes(),
                    )
                    .await
                    .unwrap();
                drop(stream);
                let (mut stream, _) = listener.accept().await.unwrap();
                let (headers, body) = read_request(&mut stream).await;
                let body = body.unwrap();
                assert!(!headers.contains("authorization:"));
                assert_eq!(body["max_tokens"], 32);
                assert!(body.get("max_completion_tokens").is_none());
                let success = json!({"choices":[{"message":{"role":"assistant","content":"OK"}}]});
                stream
                    .write_all(http_response("200 OK", "", &success.to_string()).as_bytes())
                    .await
                    .unwrap();
            };
            let (result, ()) = tokio::join!(
                run(
                    ProviderApi::OpenaiCompletions,
                    url,
                    String::new(),
                    Request::Test("local-model".into()),
                ),
                service
            );
            assert!(matches!(result, Ok(Output::Tested)));
        });
    }

    #[test]
    fn declines_redirects_and_cross_origin_credential_forwarding() {
        with_runtime(async {
            let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let location = format!(
                "location: http://{}/models\r\n",
                target.local_addr().unwrap()
            );
            let response = http_response("307 Temporary Redirect", &location, KEY);
            let exchange = exchange(
                ProviderApi::AnthropicMessages,
                "",
                Request::Models,
                response,
            );
            let (observation, (result, _, _)) = tokio::join!(
                timeout(Duration::from_millis(200), target.accept()),
                exchange
            );
            assert!(observation.is_err());
            assert_eq!(
                result.err().unwrap(),
                format!("供应商返回了重定向（HTTP 307）。{API_ROOT_HINT}")
            );
        });
    }

    #[test]
    fn identifies_an_html_page_instead_of_a_model_catalog() {
        with_runtime(async {
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\n\r\n{KEY}",
                KEY.len()
            );
            let (result, _, _) = exchange(
                ProviderApi::OpenaiResponses,
                "/gateway",
                Request::Models,
                response,
            )
            .await;
            assert_eq!(
                result.err().unwrap(),
                format!("供应商返回了网页（HTTP 200）。{API_ROOT_HINT}")
            );
        });
    }

    #[test]
    fn limits_declared_and_chunked_response_bodies() {
        with_runtime(async {
            let body = "x".repeat(MAX_RESPONSE_BYTES + 1);
            for response in [
                http_response("200 OK", "", &body),
                format!(
                    "HTTP/1.1 200 OK\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
                    body.len()
                ),
            ] {
                let (result, _, _) = exchange(
                    ProviderApi::OpenaiCompletions,
                    "/v1",
                    Request::Models,
                    response,
                )
                .await;
                assert_eq!(result.err().as_deref(), Some(LARGE_RESPONSE));
            }
        });
    }
}
