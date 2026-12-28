//! OpenAI 公开 Responses API 的 Persistent Reasoning（Beta）适配与后台任务生命周期工具。
//!
//! 区分三条路径：
//! - 官方 Codex 后端（`chatgpt.com/backend-api/codex`）：直接接收 `reasoning.effort = "persistent"`，
//!   本模块不改写其请求体；
//! - OpenAI 公开 Responses API（`api.openai.com` / `*.openai.com` 且非 `/backend-api/`）：
//!   命中 `reasoning.effort = "persistent"`（或显式传入 `reasoning.experimental.persistent`）时，
//!   按官方文档改写为 `reasoning.experimental.persistent.deadline = "24h"`、移除 `reasoning.effort`、
//!   将非 `"disabled"` 的 `truncation` 设为 `"disabled"`、补充托管工具 `{"type":"clock"}`，
//!   并在未显式关闭时设置 `background: true`；
//! - 第三方 Chat / Anthropic 上游：由 `normalize_extended_effort` 将 `ultra` / `persistent`
//!   兜底映射为 `max`，避免把上游不认识的扩展档位原样甩出。

use std::time::Duration;

use reqwest::header::HeaderMap;
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::{network::OutboundClient, Error, Result};

/// OpenAI 公开 Responses API Persistent Beta 当前支持的默认 deadline。
pub(crate) const PERSISTENT_DEADLINE: &str = "24h";

/// 后台轮询与续传的连续瞬时失败容忍上限，防止死循环。
const MAX_TRANSIENT_RETRIES: u32 = 3;

/// 后台轮询退避上限（毫秒）。
const MAX_POLL_INTERVAL_MS: u64 = 5_000;

/// 取消远端后台任务的独立短超时，避免主取消流程被网络阻塞。
const CANCEL_TIMEOUT: Duration = Duration::from_secs(5);

/// 后台轮询响应 JSON 的读取上限（与 Codex 常规成功体一致）。
const MAX_POLL_BODY_BYTES: usize = 16 * 1024 * 1024;

/// 仅匹配 OpenAI 公开 Responses API（`api.openai.com` / `*.openai.com`），
/// 明确排除 `chatgpt.com` 与 `/backend-api/`（Codex 内部后端使用原生 `effort = "persistent"`）。
pub(crate) fn is_public_openai_responses_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url) else {
        return false;
    };
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.to_ascii_lowercase();
    let is_openai_host = host == "api.openai.com" || host.ends_with(".openai.com");
    let is_codex_backend = parsed.path().to_ascii_lowercase().contains("/backend-api/");
    is_openai_host && !is_codex_backend
}

/// 将 Codex 扩展档位兜底映射为非 OpenAI Responses 上游普遍接受的标准档位。
pub(crate) fn normalize_extended_effort(raw: &str) -> &str {
    match raw {
        "minimal" => "low",
        "ultra" | "persistent" => "max",
        other => other,
    }
}

/// 检查 Codex 请求是否处于活跃的 `<persistent_mode>` 会话中。
///
/// Codex Desktop 在开启 Persistent 模式时，会向 `system`/`developer` 消息注入
/// `<persistent_mode>...</persistent_mode>`（含 `"now in persistent mode"`），同时可能将
/// 顶层 `reasoning.effort` 置为 `"disabled"` 以停用标准标量思考档位。
/// 本函数只解析 `<persistent_mode>` 标签块与明确的关闭声明，避免被 `<app-context>` 中的
/// 常规说明文本（如 `"In Persistent mode, when the requested result is ready..."`）误触发。
pub(crate) fn has_active_codex_persistent_mode(source: &Value) -> bool {
    let mut active = false;
    if let Some(instructions) = source.get("instructions").and_then(Value::as_str) {
        update_persistent_mode_state(instructions, &mut active);
    }
    if let Some(items) = source.get("input").and_then(Value::as_array) {
        for item in items {
            let is_message = item
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("message")
                == "message";
            let is_instruction_role = matches!(
                item.get("role").and_then(Value::as_str),
                Some("system" | "developer")
            );
            if !is_message || !is_instruction_role {
                continue;
            }
            if let Some(text) = extract_instruction_text(item.get("content")) {
                update_persistent_mode_state(&text, &mut active);
            }
        }
    }
    active
}

/// 当 Codex 客户端处于 `<persistent_mode>` 且未传有效档位（缺失 / `null` / `""` / `none` /
/// `off` / `disabled`）时，将 `source["reasoning"]["effort"]` 还原为 `"persistent"`。
///
/// 显式指定的常规或扩展档位（如 `low`..`max`、`ultra`、`persistent`）不会被覆盖；
/// 畸形非对象非 `null` 的 `reasoning` 字段留给 `normalize_reasoning` 报错。
pub(crate) fn restore_codex_persistent_effort(source: &mut Value) -> bool {
    if !has_active_codex_persistent_mode(source) {
        return false;
    }
    let Some(object) = source.as_object_mut() else {
        return false;
    };
    let is_placeholder_or_missing = match object.get("reasoning") {
        None | Some(Value::Null) => true,
        Some(Value::Object(reasoning)) => match reasoning.get("effort") {
            None | Some(Value::Null) => true,
            Some(Value::String(effort)) => matches!(
                effort.trim().to_ascii_lowercase().as_str(),
                "" | "none" | "off" | "disabled"
            ),
            Some(_) => false,
        },
        Some(_) => return false,
    };
    if !is_placeholder_or_missing {
        return false;
    }
    match object.get_mut("reasoning") {
        Some(Value::Object(reasoning)) => {
            reasoning.insert("effort".into(), json!("persistent"));
        }
        _ => {
            object.insert("reasoning".into(), json!({"effort": "persistent"}));
        }
    }
    true
}

fn extract_instruction_text(content: Option<&Value>) -> Option<String> {
    match content? {
        Value::String(text) => Some(text.clone()),
        Value::Array(parts) => {
            let mut out = String::new();
            for part in parts {
                if let Some(text) = part.get("text").and_then(Value::as_str) {
                    out.push_str(text);
                    out.push('\n');
                }
            }
            (!out.is_empty()).then_some(out)
        }
        _ => None,
    }
}

fn update_persistent_mode_state(text: &str, active: &mut bool) {
    let lower = text.to_ascii_lowercase();
    let mut rest = lower.as_str();
    let open_tag = "<persistent_mode>";
    let close_tag = "</persistent_mode>";
    while let Some(open_idx) = rest.find(open_tag) {
        let before = &rest[..open_idx];
        if contains_persistent_disable_phrase(before) {
            *active = false;
        }
        let after_open = &rest[open_idx + open_tag.len()..];
        let (block, remaining) = match after_open.find(close_tag) {
            Some(close_idx) => (
                &after_open[..close_idx],
                &after_open[close_idx + close_tag.len()..],
            ),
            None => (after_open, ""),
        };
        if contains_persistent_disable_phrase(block) {
            *active = false;
        } else if block.contains("now in persistent mode") {
            *active = true;
        }
        rest = remaining;
    }
    if contains_persistent_disable_phrase(rest) {
        *active = false;
    }
}

fn contains_persistent_disable_phrase(lower: &str) -> bool {
    [
        "no longer in persistent mode",
        "not in persistent mode",
        "persistent mode has been disabled",
        "persistent mode is disabled",
        "persistent mode is now disabled",
        "disable persistent mode",
        "disabled persistent mode",
        "exited persistent mode",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// 对发往 OpenAI 公开 Responses API 的请求体执行 Persistent Beta 参数适配。
///
/// 在 `extra_params` 合并之后调用，以便尊重用户显式配置的 `deadline` 或 `background: false`。
/// 返回本次请求最终是否启用了 Persistent 模式。
pub(crate) fn apply_public_persistent_params(body: &mut Value, url: &str) -> bool {
    if !is_public_openai_responses_url(url) {
        return false;
    }
    let Some(object) = body.as_object_mut() else {
        return false;
    };

    let effort_is_persistent = object
        .get("reasoning")
        .and_then(|reasoning| reasoning.get("effort"))
        .and_then(Value::as_str)
        .is_some_and(|effort| effort.trim().eq_ignore_ascii_case("persistent"));
    let has_experimental_persistent = object
        .get("reasoning")
        .and_then(|reasoning| reasoning.get("experimental"))
        .and_then(|experimental| experimental.get("persistent"))
        .is_some_and(Value::is_object);

    if !effort_is_persistent && !has_experimental_persistent {
        return false;
    }

    // `reasoning.effort` 与 `reasoning.experimental.persistent` 互斥，必须移除前者。
    if let Some(Value::Object(reasoning)) = object.get_mut("reasoning") {
        reasoning.remove("effort");
        let experimental = reasoning
            .entry("experimental".to_owned())
            .or_insert_with(|| Value::Object(Map::new()));
        if !experimental.is_object() {
            *experimental = Value::Object(Map::new());
        }
        if let Some(experimental_obj) = experimental.as_object_mut() {
            let persistent = experimental_obj
                .entry("persistent".to_owned())
                .or_insert_with(|| Value::Object(Map::new()));
            if !persistent.is_object() {
                *persistent = Value::Object(Map::new());
            }
            if let Some(persistent_obj) = persistent.as_object_mut() {
                let missing_deadline = persistent_obj
                    .get("deadline")
                    .and_then(Value::as_str)
                    .is_none_or(|value| value.trim().is_empty());
                if missing_deadline {
                    persistent_obj.insert("deadline".into(), json!(PERSISTENT_DEADLINE));
                }
            }
        }
    }

    // OpenAI Persistent Reasoning 与 `truncation` 互斥：若请求携带了其它值，强制设为 `disabled`。
    if let Some(truncation) = object.get("truncation") {
        let already_disabled = truncation.is_null()
            || truncation
                .as_str()
                .is_some_and(|value| value.eq_ignore_ascii_case("disabled"));
        if !already_disabled {
            object.insert("truncation".into(), json!("disabled"));
        }
    }

    // 必须包含托管 `clock` 工具，模型据此感知剩余执行时间预算。
    let tools = object
        .entry("tools".to_owned())
        .or_insert_with(|| Value::Array(Vec::new()));
    if !tools.is_array() {
        *tools = Value::Array(Vec::new());
    }
    if let Some(list) = tools.as_array_mut() {
        let has_clock = list
            .iter()
            .any(|tool| tool.get("type").and_then(Value::as_str) == Some("clock"));
        if !has_clock {
            list.push(json!({"type": "clock"}));
        }
    }

    // 默认开启 `background: true` 以支持长任务异步执行；尊重显式 `background: false`。
    let background_unset = object.get("background").is_none_or(Value::is_null);
    if background_unset {
        object.insert("background".into(), json!(true));
    }

    true
}

pub(crate) fn is_background_enabled(body: &Value) -> bool {
    body.get("background").and_then(Value::as_bool) == Some(true)
}

pub(crate) fn response_status_is_pending(response: &Value) -> bool {
    matches!(
        response.get("status").and_then(Value::as_str),
        Some("queued" | "in_progress")
    )
}

pub(crate) fn response_id(response: &Value) -> Option<String> {
    response
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn build_response_sub_url(
    base_url: &str,
    response_id: &str,
    suffix: Option<&str>,
    extra_query: &[(&str, String)],
) -> Result<String> {
    let mut url = reqwest::Url::parse(base_url)
        .map_err(|error| Error::Config(format!("invalid Responses URL '{base_url}': {error}")))?;
    let existing_query: Vec<(String, String)> = url
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    {
        let mut segments = url
            .path_segments_mut()
            .map_err(|_| Error::Config(format!("Responses URL cannot be a base: {base_url}")))?;
        segments.pop_if_empty();
        segments.push(response_id);
        if let Some(suffix) = suffix {
            segments.push(suffix);
        }
    }
    url.set_query(None);
    if !existing_query.is_empty() || !extra_query.is_empty() {
        let mut pairs = url.query_pairs_mut();
        for (key, value) in existing_query {
            if extra_query
                .iter()
                .any(|(override_key, _)| *override_key == key)
            {
                continue;
            }
            pairs.append_pair(&key, &value);
        }
        for (key, value) in extra_query {
            pairs.append_pair(key, value);
        }
    }
    Ok(url.into())
}

pub(crate) fn background_retrieve_url(base_url: &str, response_id: &str) -> Result<String> {
    build_response_sub_url(base_url, response_id, None, &[])
}

pub(crate) fn background_stream_url(
    base_url: &str,
    response_id: &str,
    starting_after: Option<u64>,
) -> Result<String> {
    let mut query = vec![("stream", "true".to_owned())];
    if let Some(seq) = starting_after {
        query.push(("starting_after", seq.to_string()));
    }
    build_response_sub_url(base_url, response_id, None, &query)
}

pub(crate) fn background_cancel_url(base_url: &str, response_id: &str) -> Result<String> {
    build_response_sub_url(base_url, response_id, Some("cancel"), &[])
}

/// 轮询处于 `queued` / `in_progress` 状态的 OpenAI Responses 后台任务，直至到达终态、超时或取消。
pub(crate) async fn poll_background_response(
    outbound: &OutboundClient,
    base_url: &str,
    api_key: &str,
    custom_headers: &HeaderMap,
    initial: Value,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<Value> {
    if !response_status_is_pending(&initial) {
        return Ok(initial);
    }
    let Some(id) = response_id(&initial) else {
        return Ok(initial);
    };
    let retrieve_url = background_retrieve_url(base_url, &id)?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut delay_ms = 500_u64;
    let mut transient_failures = 0_u32;

    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
            return Err(Error::Timeout(format!(
                "background Responses task {id} did not finish before timeout"
            )));
        }
        let sleep_dur =
            Duration::from_millis(delay_ms).min(deadline.saturating_duration_since(now));
        tokio::select! {
            _ = cancellation.cancelled() => {
                cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
                return Err(Error::Cancelled);
            }
            _ = tokio::time::sleep(sleep_dur) => {}
        }
        delay_ms = delay_ms.saturating_mul(2).min(MAX_POLL_INTERVAL_MS);

        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
            return Err(Error::Timeout(format!(
                "background Responses task {id} did not finish before timeout"
            )));
        }
        let request = outbound
            .client()
            .get(&retrieve_url)
            .bearer_auth(api_key)
            .headers(custom_headers.clone())
            .timeout(remaining);
        let response = tokio::select! {
            _ = cancellation.cancelled() => {
                cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
                return Err(Error::Cancelled);
            }
            sent = request.send() => match sent {
                Ok(response) => response,
                Err(error) => {
                    transient_failures += 1;
                    if transient_failures <= MAX_TRANSIENT_RETRIES {
                        tracing::warn!(
                            response_id = %id,
                            attempt = transient_failures,
                            error = %crate::diagnostics::error_chain(&error),
                            "transient error while polling background Responses task; retrying"
                        );
                        continue;
                    }
                    return Err(Error::Network(crate::diagnostics::error_chain(&error)));
                }
            },
        };
        let status = response.status();
        if !status.is_success() {
            let code = status.as_u16();
            if matches!(code, 502..=504) && transient_failures < MAX_TRANSIENT_RETRIES {
                transient_failures += 1;
                tracing::warn!(
                    response_id = %id,
                    status = code,
                    attempt = transient_failures,
                    "transient gateway status while polling background Responses task; retrying"
                );
                continue;
            }
            let body = response.text().await.unwrap_or_else(|_| String::new());
            return Err(Error::UpstreamRejected {
                label: "OpenAI Responses background poll".into(),
                status: code,
                body,
                retry_after_secs: None,
            });
        }
        transient_failures = 0;

        let mut bytes = Vec::new();
        let mut response = response;
        while let Some(chunk) = tokio::select! {
            _ = cancellation.cancelled() => {
                cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
                return Err(Error::Cancelled);
            }
            chunk = tokio::time::timeout(
                deadline.saturating_duration_since(tokio::time::Instant::now()),
                response.chunk(),
            ) => match chunk {
                Ok(chunk) => chunk.map_err(Error::Http)?,
                Err(_) => {
                    cancel_background_response(outbound, base_url, api_key, custom_headers, &id).await;
                    return Err(Error::Timeout(format!(
                        "background Responses task {id} poll body timed out"
                    )));
                }
            }
        } {
            if bytes.len().saturating_add(chunk.len()) > MAX_POLL_BODY_BYTES {
                return Err(Error::Provider(
                    "background Responses poll response exceeded size limit".into(),
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|error| {
            Error::Provider(format!("invalid JSON in background poll response: {error}"))
        })?;
        if !response_status_is_pending(&value) {
            return Ok(value);
        }
    }
}

/// 续传后台 Responses SSE 流所需的请求参数。
pub(crate) struct BackgroundStreamRequest<'a> {
    pub outbound: &'a OutboundClient,
    pub base_url: &'a str,
    pub api_key: &'a str,
    pub custom_headers: &'a HeaderMap,
    pub response_id: &'a str,
    pub starting_after: Option<u64>,
    pub timeout: Duration,
}

/// 通过 `GET /v1/responses/{id}?stream=true&starting_after={seq}` 续传中断的后台 SSE 流。
pub(crate) async fn open_background_stream(
    params: BackgroundStreamRequest<'_>,
    cancellation: &CancellationToken,
) -> Result<Option<reqwest::Response>> {
    let BackgroundStreamRequest {
        outbound,
        base_url,
        api_key,
        custom_headers,
        response_id,
        starting_after,
        timeout,
    } = params;
    let stream_url = background_stream_url(base_url, response_id, starting_after)?;
    let request = outbound
        .client()
        .get(&stream_url)
        .bearer_auth(api_key)
        .headers(custom_headers.clone())
        .timeout(timeout);
    let response = tokio::select! {
        _ = cancellation.cancelled() => {
            cancel_background_response(outbound, base_url, api_key, custom_headers, response_id).await;
            return Ok(None);
        }
        sent = request.send() => match sent {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(
                    response_id,
                    starting_after,
                    error = %crate::diagnostics::error_chain(&error),
                    "failed to reconnect background Responses SSE stream"
                );
                return Err(Error::Network(crate::diagnostics::error_chain(&error)));
            }
        }
    };
    if !response.status().is_success() {
        let status = response.status().as_u16();
        let body = response.text().await.unwrap_or_default();
        return Err(Error::UpstreamRejected {
            label: "OpenAI Responses background resume".into(),
            status,
            body,
            retry_after_secs: None,
        });
    }
    Ok(Some(response))
}

/// 尽力而为取消远端后台任务（带短超时），失败仅记日志。
pub(crate) async fn cancel_background_response(
    outbound: &OutboundClient,
    base_url: &str,
    api_key: &str,
    custom_headers: &HeaderMap,
    response_id: &str,
) {
    let Ok(cancel_url) = background_cancel_url(base_url, response_id) else {
        return;
    };
    let result = outbound
        .client()
        .post(&cancel_url)
        .bearer_auth(api_key)
        .headers(custom_headers.clone())
        .timeout(CANCEL_TIMEOUT)
        .send()
        .await;
    match result {
        Ok(response) if response.status().is_success() => {
            tracing::info!(response_id, "cancelled background Responses task");
        }
        Ok(response) => {
            tracing::warn!(
                response_id,
                status = response.status().as_u16(),
                "background Responses cancel returned non-success status"
            );
        }
        Err(error) => {
            tracing::warn!(
                response_id,
                error = %crate::diagnostics::error_chain(&error),
                "failed to cancel background Responses task"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_openai_responses_url_excludes_chatgpt_and_third_party_hosts() {
        assert!(is_public_openai_responses_url(
            "https://api.openai.com/v1/responses"
        ));
        assert!(is_public_openai_responses_url(
            "https://us.api.openai.com/v1/responses"
        ));
        assert!(!is_public_openai_responses_url(
            "https://chatgpt.com/backend-api/codex/responses"
        ));
        assert!(!is_public_openai_responses_url(
            "https://api.openai.com/backend-api/codex/responses"
        ));
        assert!(!is_public_openai_responses_url(
            "https://relay.example.com/v1/responses"
        ));
        assert!(!is_public_openai_responses_url("not-a-url"));
    }

    #[test]
    fn persistent_effort_converts_to_public_beta_params_with_clock_and_background() {
        let mut body = json!({
            "model": "gpt-6.3-astra",
            "input": "migrate repo",
            "reasoning": {"effort": "persistent", "summary": "auto"},
            "truncation": "auto",
            "tools": [{"type": "function", "name": "shell"}]
        });
        assert!(apply_public_persistent_params(
            &mut body,
            "https://api.openai.com/v1/responses"
        ));
        assert_eq!(
            body["reasoning"],
            json!({
                "summary": "auto",
                "experimental": {"persistent": {"deadline": "24h"}}
            })
        );
        assert_eq!(body["truncation"], "disabled");
        assert_eq!(body["background"], true);
        assert_eq!(
            body["tools"],
            json!([
                {"type": "function", "name": "shell"},
                {"type": "clock"}
            ])
        );
    }

    #[test]
    fn persistent_beta_params_respect_explicit_deadline_background_false_and_existing_clock() {
        let mut body = json!({
            "model": "gpt-6.3-astra",
            "reasoning": {
                "effort": "high",
                "experimental": {"persistent": {"deadline": "12h"}}
            },
            "background": false,
            "tools": [{"type": "clock"}]
        });
        assert!(apply_public_persistent_params(
            &mut body,
            "https://api.openai.com/v1/responses"
        ));
        assert!(body["reasoning"].get("effort").is_none());
        assert_eq!(
            body["reasoning"]["experimental"]["persistent"]["deadline"],
            "12h"
        );
        assert_eq!(body["background"], false);
        assert_eq!(body["tools"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn chatgpt_and_third_party_urls_are_left_unchanged() {
        for url in [
            "https://chatgpt.com/backend-api/codex/responses",
            "https://relay.example.com/v1/responses",
        ] {
            let mut body = json!({
                "model": "gpt-6.3-astra",
                "reasoning": {"effort": "persistent"},
                "truncation": "auto"
            });
            let before = body.clone();
            assert!(!apply_public_persistent_params(&mut body, url));
            assert_eq!(body, before);
        }
    }

    #[test]
    fn background_urls_preserve_existing_query_parameters() {
        let base = "https://api.openai.com/v1/responses?api-version=2026-12-01";
        assert_eq!(
            background_retrieve_url(base, "resp_123").unwrap(),
            "https://api.openai.com/v1/responses/resp_123?api-version=2026-12-01"
        );
        assert_eq!(
            background_stream_url(base, "resp_123", Some(42)).unwrap(),
            "https://api.openai.com/v1/responses/resp_123?api-version=2026-12-01&stream=true&starting_after=42"
        );
        assert_eq!(
            background_cancel_url(base, "resp_123").unwrap(),
            "https://api.openai.com/v1/responses/resp_123/cancel?api-version=2026-12-01"
        );
    }

    #[tokio::test]
    async fn poll_and_cancel_background_response_via_http() {
        use axum::{
            extract::Path,
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };

        let polls = Arc::new(AtomicUsize::new(0));
        let cancels = Arc::new(AtomicUsize::new(0));
        let polls_srv = polls.clone();
        let cancels_srv = cancels.clone();
        let app = Router::new()
            .route(
                "/v1/responses/{id}",
                get(move |Path(id): Path<String>| {
                    let count = polls_srv.fetch_add(1, Ordering::SeqCst);
                    async move {
                        if count == 0 {
                            Json(json!({"id": id, "status": "in_progress"}))
                        } else {
                            Json(json!({"id": id, "status": "completed", "output": []}))
                        }
                    }
                }),
            )
            .route(
                "/v1/responses/{id}/cancel",
                post(move |Path(id): Path<String>| {
                    cancels_srv.fetch_add(1, Ordering::SeqCst);
                    async move { Json(json!({"id": id, "status": "cancelled"})) }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let base_url = format!("http://{addr}/v1/responses");
        let outbound = OutboundClient::fixed(reqwest::Client::new());

        let result = poll_background_response(
            &outbound,
            &base_url,
            "test-key",
            &HeaderMap::new(),
            json!({"id": "resp_poll_1", "status": "queued"}),
            Duration::from_secs(10),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        assert_eq!(result["status"], "completed");
        assert_eq!(polls.load(Ordering::SeqCst), 2);

        cancel_background_response(
            &outbound,
            &base_url,
            "test-key",
            &HeaderMap::new(),
            "resp_poll_1",
        )
        .await;
        assert_eq!(cancels.load(Ordering::SeqCst), 1);

        server.abort();
    }

    #[test]
    fn restores_persistent_effort_only_when_persistent_mode_tag_is_active() {
        let mut persistent_req = json!({
            "reasoning": {"effort": "disabled", "summary": "auto"},
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": [{
                        "type": "input_text",
                        "text": "<app-context>In Persistent mode, share results.</app-context>\n<persistent_mode>\n## Overview\nYou are now in persistent mode for this session until explicitly disabled by a later developer message.\n</persistent_mode>"
                    }]
                },
                {"type": "message", "role": "user", "content": "read repo"}
            ]
        });
        assert!(restore_codex_persistent_effort(&mut persistent_req));
        assert_eq!(
            persistent_req["reasoning"],
            json!({"effort": "persistent", "summary": "auto"})
        );

        // 普通会话仅有 <app-context> 说明，不含 <persistent_mode> 标签：必须保持 disabled 不误伤。
        let mut normal_disabled = json!({
            "reasoning": {"effort": "disabled"},
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": "<app-context>In Persistent mode, when the requested result is ready, share it.</app-context>"
                }
            ]
        });
        assert!(!restore_codex_persistent_effort(&mut normal_disabled));
        assert_eq!(normal_disabled["reasoning"]["effort"], "disabled");

        // 后续 developer 消息明确关闭 persistent mode 时，不再还原。
        let mut exited = json!({
            "reasoning": {"effort": "disabled"},
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": "<persistent_mode>\nYou are now in persistent mode for this session.\n</persistent_mode>"
                },
                {
                    "type": "message",
                    "role": "developer",
                    "content": "You are no longer in persistent mode."
                }
            ]
        });
        assert!(!restore_codex_persistent_effort(&mut exited));
        assert_eq!(exited["reasoning"]["effort"], "disabled");

        // 显式指定标准档位时绝不覆盖。
        let mut explicit_xhigh = json!({
            "reasoning": {"effort": "xhigh"},
            "input": [
                {
                    "type": "message",
                    "role": "developer",
                    "content": "<persistent_mode>\nYou are now in persistent mode for this session.\n</persistent_mode>"
                }
            ]
        });
        assert!(!restore_codex_persistent_effort(&mut explicit_xhigh));
        assert_eq!(explicit_xhigh["reasoning"]["effort"], "xhigh");
    }
}
