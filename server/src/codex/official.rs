//! 官方 ChatGPT Responses 透传。
//!
//! 混合模式下，客户端把官方模型 slug 发到本机网关。这里只做三件事：校验调用方
//! 已经由 gateway 校验过、把请求原样转发到官方 Codex 后端、把响应原样流回去。
//!
//! 官方请求的语义不在本模块翻译：`use_responses_lite`、`code_mode_only`、托管工具、
//! 加密推理都由官方客户端和官方后端自己处理。任何本地桥接都只用于自有模型。

use crate::{
    model::{is_sensitive_header, ProviderType},
    provider::{CallRecorder, FinishReason},
    Error, Result,
};
use axum::http::{HeaderMap, HeaderName, StatusCode};
use bytes::Bytes;
use serde_json::Value;
use std::path::Path;

/// 官方 ChatGPT 登录的 Codex 推理入口。API Key 模式不走这里。
pub(crate) const CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

/// 本机网关用于识别官方请求的本地头；不转发给官方后端。
pub(crate) const LOCAL_HEADER: &str = "x-byok-gateway";

/// 读取 400 纠偏检测响应体时的上限，避免异常超大错误体占用内存。
pub(crate) const MAX_RECTIFY_ERROR_BYTES: usize = 64 * 1024;

/// 低于该字节数不做 zstd 请求体压缩：省下的流量抵不上多一次回退重发的风险。
const ZSTD_REQUEST_THRESHOLD: usize = 64 * 1024;
/// 与 Codex 官方客户端保持一致的 zstd 压缩级别。
const ZSTD_REQUEST_LEVEL: i32 = 3;
/// 记录因压缩被拒且明文成功的会话数上限。
const PLAIN_SESSIONS_LIMIT: usize = 1024;

fn plain_sessions() -> &'static parking_lot::Mutex<std::collections::HashSet<String>> {
    static SESSIONS: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashSet<String>>> =
        std::sync::OnceLock::new();
    SESSIONS.get_or_init(|| parking_lot::Mutex::new(std::collections::HashSet::new()))
}

/// 仅对官方 ChatGPT Codex Responses 端点启用请求体 zstd 压缩，避免影响自定义地址或本地 mock。
pub(crate) fn accepts_zstd_request(base_url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(&target_url(base_url)) else {
        return false;
    };
    url.scheme() == "https"
        && url
            .host_str()
            .is_some_and(|host| host.eq_ignore_ascii_case("chatgpt.com"))
        && url.path() == "/backend-api/codex/responses"
}

pub(crate) fn session_uses_plain(thread_id: Option<&str>) -> bool {
    let Some(thread_id) = thread_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return false;
    };
    plain_sessions().lock().contains(thread_id)
}

/// 仅在客户端提供了真实 `thread_id` 时记住该会话后续直发明文，避免每轮重复试错。
pub(crate) fn remember_plain_session(thread_id: Option<&str>) {
    let Some(thread_id) = thread_id.map(str::trim).filter(|id| !id.is_empty()) else {
        return;
    };
    let mut sessions = plain_sessions().lock();
    if sessions.len() >= PLAIN_SESSIONS_LIMIT {
        sessions.clear();
    }
    sessions.insert(thread_id.to_owned());
}

/// 准备发往官方端点的 zstd 请求体：
/// - 满足条件且存在 `reusable_zstd` 时零重压复用入站原始字节；
/// - 否则在阻塞线程池以级别 3 压缩；
/// - 返回 `None` 表示压缩期间被取消，`Some(None)` 表示改发明文。
pub(crate) async fn prepare_zstd_payload(
    plain: &Bytes,
    reusable_zstd: Option<&Bytes>,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Option<Option<Bytes>> {
    if plain.len() < ZSTD_REQUEST_THRESHOLD {
        return Some(None);
    }
    if let Some(raw) = reusable_zstd {
        if raw.len() < plain.len() {
            return Some(Some(raw.clone()));
        }
    }
    let source = plain.clone();
    let plain_len = plain.len();
    let task = tokio::task::spawn_blocking(move || {
        zstd::stream::encode_all(std::io::Cursor::new(source), ZSTD_REQUEST_LEVEL)
    });
    tokio::select! {
        _ = cancellation.cancelled() => None,
        result = task => match result {
            Ok(Ok(encoded)) if encoded.len() < plain_len => Some(Some(Bytes::from(encoded))),
            Ok(Ok(_)) => Some(None),
            Ok(Err(error)) => {
                tracing::warn!(%error, "failed to zstd-compress official Codex request; sending plain body");
                Some(None)
            }
            Err(error) => {
                tracing::warn!(%error, "official Codex zstd compression task failed; sending plain body");
                Some(None)
            }
        }
    }
}

fn is_compression_rejection_message(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "content-encoding",
        "content encoding",
        "body_encoding",
        "zstd",
        "decompress",
    ]
    .iter()
    .any(|marker| lower.contains(marker))
}

/// 判断官方响应是否明确在拒绝 zstd 压缩请求体（对齐 CC Switch `request_compression`）。
pub(crate) fn is_compression_rejection(status: StatusCode, error_body: &[u8]) -> bool {
    if status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
        return true;
    }
    if status != StatusCode::BAD_REQUEST {
        return false;
    }
    let Ok(body) = serde_json::from_slice::<Value>(error_body) else {
        // 兼容上游或反代直接返回纯文本 400（如 `unsupported content-encoding: zstd`）。
        let raw = String::from_utf8_lossy(error_body);
        return is_compression_rejection_message(&raw);
    };
    if body.get("detail").and_then(Value::as_str) == Some("Bad Request") {
        return true;
    }
    // 同时覆盖嵌套对象 `error.{code,message,detail}`、字符串型 `error` 与顶层字段。
    let matched = [
        body.pointer("/error/code"),
        body.pointer("/error/message"),
        body.pointer("/error/detail"),
        body.get("code"),
        body.get("message"),
        body.get("error"),
        body.get("detail"),
    ]
    .into_iter()
    .flatten()
    .filter_map(Value::as_str)
    .any(is_compression_rejection_message);
    matched
}

/// 剥离发往官方 Codex 后端请求体中的 BYOK 私有推理回放信封（`byok-codex-replay-v1:`）。
///
/// 混合模式同一会话从第三方模型切回官方模型时，历史 `reasoning.encrypted_content`
/// 里可能仍残留 BYOK 封装的跨轮推理状态。官方后端无法解密这些信封，会直接返回
/// HTTP 400 `invalid_encrypted_content`。此处主动移除该字段，同时完整保留 `summary`、
/// `content` 与所有对话/工具上下文；官方自己签发的密文原样保留不动。
///
/// 未发现需要清洗的内容时返回 `None`，调用方可直接零拷贝复用原始请求字节。
pub(crate) fn strip_byok_replay_content(body: &Value) -> Option<(Value, usize)> {
    let mut cloned = None;
    let mut changed = 0usize;
    let items = body.get("input")?.as_array()?;
    for (idx, item) in items.iter().enumerate() {
        let Some(raw) = item.get("encrypted_content").and_then(Value::as_str) else {
            continue;
        };
        if !raw
            .trim_start()
            .starts_with(crate::codex::bridge::REPLAY_PREFIX)
        {
            continue;
        }
        let target = cloned.get_or_insert_with(|| body.clone());
        let Some(target_items) = target.get_mut("input").and_then(Value::as_array_mut) else {
            break;
        };
        if let Some(obj) = target_items[idx].as_object_mut() {
            obj.remove("encrypted_content");
            // 第三方/BYOK 产生的 `rs_*` ID 不存在于官方服务端；在 `store: false` 模式下
            // 保留无密文 `id` 会直接触发 HTTP 404 `Item with id 'rs_...' not found`。
            if obj.get("type").and_then(Value::as_str) == Some("reasoning") {
                obj.remove("id");
                obj.remove("internal_chat_message_metadata_passthrough");
            }
            changed += 1;
        }
    }
    if changed == 0 {
        return None;
    }
    let mut next = cloned?;
    if let Some(target_items) = next.get_mut("input").and_then(Value::as_array_mut) {
        target_items.retain(|item| !is_empty_reasoning_item(item));
    }
    Some((next, changed))
}

/// 判断官方 HTTP 400 错误体是否属于加密推理状态校验失败（对齐 CC Switch `opaque_state_rectifier`）。
///
/// 仅认上游明确自证的错误码或固定措辞，避免普通参数校验错误（例如提示某参数不支持 `encrypted_content`）
/// 被宽泛子串误判而触发无谓重试甚至误删推理项。
pub(crate) fn is_opaque_reasoning_error(error_body: &[u8]) -> bool {
    let payload = serde_json::from_slice::<Value>(error_body).ok();
    if let Some(json) = payload.as_ref() {
        if json.pointer("/error/code").and_then(Value::as_str) == Some("invalid_encrypted_content")
        {
            return true;
        }
        let messages = [
            json.pointer("/error/message"),
            json.get("message"),
            json.get("error"),
            json.get("detail"),
        ]
        .into_iter()
        .flatten()
        .filter_map(Value::as_str);
        for msg in messages {
            if is_opaque_reasoning_message(msg) {
                return true;
            }
        }
        return false;
    }
    let raw = String::from_utf8_lossy(error_body);
    is_opaque_reasoning_message(&raw)
}

fn is_opaque_reasoning_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    (lower.contains("the encrypted content")
        && (lower.contains("could not be verified") || lower.contains("could not be decrypted")))
        || (lower.contains("was not issued to this caller")
            && (lower.contains("encrypted_content") || lower.contains("reasoning")))
        || (lower.contains("not found") && lower.contains("items are not persisted when"))
        || lower.contains("invalid encrypted reasoning")
        || (lower.contains("rs_")
            && (lower.contains("not found")
                || lower.contains("could not be verified")
                || lower.contains("could not be decrypted")))
}

/// 官方返回 400 加密推理校验失败时，构造一次纠偏重试请求体（绝不修改消息与工具调用上下文）。
///
/// 第 1 优先级：剥离仍残留在 `input` 中的所有 `reasoning.encrypted_content`
///（如跨账号/跨组织官方密文），保留可见 `summary`/`content`，空壳项一并移除。
/// 第 2 优先级：若 `encrypted_content` 已清空但官方仍拒收无密文的 `reasoning` 项
///（如第三方生成的 `rs_*` ID 在官方无状态模式校验失败），移除无密文 `reasoning` 项。
pub(crate) fn retry_body_after_opaque_error(
    current: &Value,
    error_body: &[u8],
) -> Option<(Value, &'static str)> {
    if !is_opaque_reasoning_error(error_body) {
        return None;
    }
    let items = current.get("input")?.as_array()?;

    // 第 1 步：剥离残余的 encrypted_content（含异源官方密文）。
    let has_encrypted = items.iter().any(|item| {
        let is_reasoning = item.get("type").and_then(Value::as_str) == Some("reasoning");
        let raw = item
            .get("encrypted_content")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        raw.is_some_and(|text| {
            is_reasoning || text.starts_with(crate::codex::bridge::REPLAY_PREFIX)
        })
    });
    if has_encrypted {
        let mut next = current.clone();
        if let Some(target_items) = next.get_mut("input").and_then(Value::as_array_mut) {
            for item in target_items.iter_mut() {
                let is_reasoning = item.get("type").and_then(Value::as_str) == Some("reasoning");
                let should_strip = item
                    .get("encrypted_content")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .is_some_and(|text| {
                        is_reasoning || text.starts_with(crate::codex::bridge::REPLAY_PREFIX)
                    });
                if should_strip {
                    if let Some(obj) = item.as_object_mut() {
                        obj.remove("encrypted_content");
                        if is_reasoning {
                            obj.remove("id");
                            obj.remove("internal_chat_message_metadata_passthrough");
                        }
                    }
                }
            }
            target_items.retain(|item| !is_empty_reasoning_item(item));
        }
        return Some((next, "stripped_encrypted_content"));
    }

    // 第 2 步：encrypted_content 已全部移除仍报校验错误，说明官方不接受无密文的 reasoning 项。
    let has_bare_reasoning = items.iter().any(|item| {
        item.get("type").and_then(Value::as_str) == Some("reasoning")
            && item
                .get("encrypted_content")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
    });
    if has_bare_reasoning {
        let mut next = current.clone();
        if let Some(target_items) = next.get_mut("input").and_then(Value::as_array_mut) {
            target_items.retain(|item| {
                !(item.get("type").and_then(Value::as_str) == Some("reasoning")
                    && item
                        .get("encrypted_content")
                        .and_then(Value::as_str)
                        .is_none_or(|s| s.trim().is_empty()))
            });
        }
        return Some((next, "dropped_bare_reasoning"));
    }

    None
}

fn is_empty_reasoning_item(item: &Value) -> bool {
    if item.get("type").and_then(Value::as_str) != Some("reasoning") {
        return false;
    }
    if item
        .get("encrypted_content")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty())
    {
        return false;
    }
    let summary_empty = match item.get("summary") {
        None | Some(Value::Null) => true,
        Some(Value::Array(parts)) => parts.iter().all(|part| {
            part.get("text")
                .and_then(Value::as_str)
                .is_none_or(|s| s.trim().is_empty())
        }),
        Some(Value::String(text)) => text.trim().is_empty(),
        _ => false,
    };
    let content_empty = match item.get("content") {
        None | Some(Value::Null) => true,
        Some(Value::Array(parts)) => parts.is_empty(),
        Some(Value::String(text)) => text.trim().is_empty(),
        _ => false,
    };
    summary_empty && content_empty
}

/// 读取 Codex 已有的 ChatGPT 登录凭据。只读，不刷新、不写回。
///
/// 0.171 的 1.x 自定义 provider 路径不会把 auth.json 里的 token 附加到我们伪造的
/// `OpenAI` provider 上；官方模型要工作，网关必须自己带上用户已经登录的凭据。
/// 凭据只用于官方转发，绝不进入日志或本地模型上游。
fn parse_auth_json(home: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(home.join("auth.json")).ok()?;
    let trimmed = raw.trim_start_matches('\u{feff}');
    serde_json::from_str::<Value>(trimmed).ok()
}

pub(crate) fn chatgpt_access_token(home: &Path) -> Option<String> {
    let auth = parse_auth_json(home)?;
    let mode = auth.get("auth_mode").and_then(Value::as_str);
    let allow_chatgpt = mode.is_none_or(|mode| mode == "chatgpt" || mode == "chatgptAuthTokens");
    if allow_chatgpt {
        if let Some(token) = auth
            .pointer("/tokens/access_token")
            .and_then(Value::as_str)
            .filter(|token| !token.trim().is_empty())
        {
            return Some(token.to_owned());
        }
    }
    auth.get("personal_access_token")
        .and_then(Value::as_str)
        .filter(|token| !token.trim().is_empty())
        .map(str::to_owned)
}

pub(crate) fn chatgpt_account_id(home: &Path) -> Option<String> {
    let auth = parse_auth_json(home)?;
    auth.pointer("/tokens/account_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

pub(crate) fn target_url(base_url: &str) -> String {
    format!("{}/responses", base_url.trim_end_matches('/'))
}

/// 转发官方 Responses 请求。返回值保留官方状态码和响应头，正文由调用方流式转发。
pub(crate) async fn forward(
    client: &reqwest::Client,
    base_url: &str,
    headers: &HeaderMap,
    body: Bytes,
    content_encoding: Option<&str>,
) -> Result<reqwest::Response> {
    let mut request = client.post(target_url(base_url));
    for (name, value) in headers {
        if should_skip_request_header(name) {
            continue;
        }
        request = request.header(name, value);
    }
    if let Some(encoding) = content_encoding {
        request = request.header(axum::http::header::CONTENT_ENCODING, encoding);
    }
    request.body(body).send().await.map_err(Error::Http)
}

fn should_skip_request_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "content-encoding"
            | "connection"
            | "transfer-encoding"
            | "keep-alive"
            | "proxy-connection"
            | "upgrade"
            | LOCAL_HEADER
    )
}

/// 官方响应头里不能直接透传的逐跳字段。正文已由 reqwest 解压，编码/长度头也不再成立。
pub(crate) fn should_skip_response_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "content-length"
            | "content-encoding"
            | "connection"
            | "transfer-encoding"
            | "keep-alive"
            | "proxy-connection"
            | "upgrade"
    )
}

const MAX_SSE_EVENT_BYTES: usize = 4 * 1024 * 1024;
const MAX_PLAIN_OBSERVE_BYTES: usize = 4 * 1024 * 1024;

/// 清洗入库请求头：剔除 ChatGPT 登录凭据、Cookie 与本机网关校验头，避免敏感信息落盘。
pub(crate) fn sanitize_headers(headers: &HeaderMap) -> Value {
    let mut output = serde_json::Map::new();
    for (name, value) in headers {
        let lower = name.as_str();
        if is_sensitive_header(lower) || lower == "chatgpt-account-id" || lower == LOCAL_HEADER {
            continue;
        }
        if let Ok(value) = value.to_str() {
            output.insert(lower.to_owned(), Value::String(value.to_owned()));
        }
    }
    Value::Object(output)
}

#[derive(Debug, PartialEq, Eq)]
enum SsePayload {
    Done,
    Data(String),
}

/// 增量 SSE 帧切分器：按字节换行切分，避免多字节 UTF-8 字符跨 chunk 被截断。
#[derive(Default)]
struct SseFrameObserver {
    pending: Vec<u8>,
    data_lines: Vec<String>,
    buffered_bytes: usize,
    disabled: bool,
}

impl SseFrameObserver {
    fn push(&mut self, chunk: &[u8]) -> Vec<SsePayload> {
        if self.disabled || chunk.is_empty() {
            return Vec::new();
        }
        if self.pending.len().saturating_add(chunk.len()) > MAX_SSE_EVENT_BYTES {
            self.disable();
            return Vec::new();
        }
        self.pending.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(pos) = self.pending.iter().position(|&b| b == b'\n') {
            let line = self.pending.drain(..=pos).collect::<Vec<u8>>();
            self.consume_line(&line[..line.len().saturating_sub(1)], &mut frames);
            if self.disabled {
                break;
            }
        }
        frames
    }

    fn finish(&mut self) -> Vec<SsePayload> {
        if self.disabled {
            return Vec::new();
        }
        let mut frames = Vec::new();
        if !self.pending.is_empty() {
            let line = std::mem::take(&mut self.pending);
            self.consume_line(&line, &mut frames);
        }
        self.flush_event(&mut frames);
        frames
    }

    fn consume_line(&mut self, raw_line: &[u8], frames: &mut Vec<SsePayload>) {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        if line.is_empty() {
            self.flush_event(frames);
            return;
        }
        if line.starts_with(b":") {
            return;
        }
        let line = String::from_utf8_lossy(line);
        let (field, value) = match line.split_once(':') {
            Some((field, rest)) => (field, rest.strip_prefix(' ').unwrap_or(rest)),
            None => (line.as_ref(), ""),
        };
        if field == "data" {
            self.buffered_bytes = self.buffered_bytes.saturating_add(value.len());
            if self.buffered_bytes > MAX_SSE_EVENT_BYTES {
                self.disable();
                return;
            }
            self.data_lines.push(value.to_owned());
        }
    }

    fn flush_event(&mut self, frames: &mut Vec<SsePayload>) {
        if self.data_lines.is_empty() {
            return;
        }
        let payload = self.data_lines.join("\n");
        self.data_lines.clear();
        self.buffered_bytes = 0;
        if payload == "[DONE]" {
            frames.push(SsePayload::Done);
        } else if !payload.trim().is_empty() {
            frames.push(SsePayload::Data(payload));
        }
    }

    fn disable(&mut self) {
        self.disabled = true;
        self.pending.clear();
        self.data_lines.clear();
        self.buffered_bytes = 0;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StreamMode {
    Detecting,
    Sse,
    Plain,
}

/// ChatGPT Codex 官方透传流的只读旁路观测器。
///
/// 所有错误只记警告，绝不中断或改写回传给客户端的原始字节流。
pub(crate) struct OfficialResponseObserver {
    recorder: CallRecorder,
    status: StatusCode,
    content_type: Option<String>,
    mode: StreamMode,
    sse: SseFrameObserver,
    plain_body: Vec<u8>,
    plain_overflow: bool,
    saw_done: bool,
    terminal: bool,
}

impl OfficialResponseObserver {
    pub(crate) fn new(recorder: CallRecorder, status: StatusCode, headers: &HeaderMap) -> Self {
        let content_type = headers
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let is_header_sse = content_type
            .as_deref()
            .is_some_and(|value| value.to_ascii_lowercase().contains("text/event-stream"));
        Self {
            recorder,
            status,
            content_type,
            mode: if is_header_sse {
                StreamMode::Sse
            } else {
                StreamMode::Detecting
            },
            sse: SseFrameObserver::default(),
            plain_body: Vec::new(),
            plain_overflow: false,
            saw_done: false,
            terminal: false,
        }
    }

    pub(crate) async fn on_chunk(&mut self, bytes: &[u8]) {
        if let Err(error) = self.recorder.response_chunk(bytes).await {
            tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to record official Codex response chunk");
        }
        if self.terminal {
            return;
        }
        match self.mode {
            StreamMode::Sse => {
                let frames = self.sse.push(bytes);
                self.process_sse_frames(frames).await;
            }
            StreamMode::Plain => {
                self.buffer_plain(bytes);
            }
            StreamMode::Detecting => {
                self.buffer_plain(bytes);
                if self.plain_overflow {
                    self.mode = StreamMode::Plain;
                    return;
                }
                if let Some(detected) = detect_stream_mode(&self.plain_body) {
                    self.mode = detected;
                    if detected == StreamMode::Sse {
                        tracing::info!(
                            call_id = self.recorder.call_id(),
                            status = self.status.as_u16(),
                            content_type = ?self.content_type,
                            "detected official Codex SSE stream from payload"
                        );
                        let buffered = std::mem::take(&mut self.plain_body);
                        let frames = self.sse.push(&buffered);
                        self.process_sse_frames(frames).await;
                    }
                }
            }
        }
    }

    fn buffer_plain(&mut self, bytes: &[u8]) {
        if self.plain_overflow {
            return;
        }
        if self.plain_body.len().saturating_add(bytes.len()) <= MAX_PLAIN_OBSERVE_BYTES {
            self.plain_body.extend_from_slice(bytes);
        } else {
            self.plain_overflow = true;
            self.plain_body.clear();
        }
    }

    pub(crate) async fn on_eof(&mut self) {
        if self.mode == StreamMode::Detecting && !self.plain_body.is_empty() {
            let trimmed = trim_ascii_start(&self.plain_body);
            if trimmed.starts_with(b"event:") || trimmed.starts_with(b"data:") {
                self.mode = StreamMode::Sse;
                let buffered = std::mem::take(&mut self.plain_body);
                let frames = self.sse.push(&buffered);
                self.process_sse_frames(frames).await;
            } else {
                self.mode = StreamMode::Plain;
            }
        }
        if self.mode == StreamMode::Sse && !self.terminal {
            let frames = self.sse.finish();
            self.process_sse_frames(frames).await;
        } else if self.mode == StreamMode::Plain
            && !self.terminal
            && self.status.is_success()
            && !self.plain_overflow
            && !self.plain_body.is_empty()
        {
            if let Ok(value) = serde_json::from_slice::<Value>(&self.plain_body) {
                if value.get("usage").is_some() || value.get("status").is_some() {
                    if let Err(error) = super::upstream::record_response(
                        &self.recorder,
                        &value,
                        ProviderType::OpenAiResponses,
                    )
                    .await
                    {
                        tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to record official Codex JSON response");
                    }
                    self.terminal = true;
                }
            }
        }

        if self.recorder.is_finished() {
            return;
        }

        if !self.status.is_success() {
            let summary = summarize_error_body(self.status, &self.plain_body);
            if let Err(error) = self.recorder.failed(&Error::Provider(summary)).await {
                tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to record official Codex HTTP error");
            }
            return;
        }

        if self.saw_done || self.mode == StreamMode::Plain {
            if let Err(error) = self.recorder.completed(FinishReason::Stop).await {
                tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to finish official Codex call");
            }
        } else {
            let error =
                Error::Provider("official Codex stream ended without a terminal response".into());
            if let Err(record_error) = self.recorder.failed(&error).await {
                tracing::warn!(call_id = self.recorder.call_id(), %record_error, "failed to record incomplete official Codex stream");
            }
        }
    }

    pub(crate) async fn on_stream_error(&mut self, error: &reqwest::Error) {
        if self.recorder.is_finished() {
            return;
        }
        let message = format!("official Codex response stream ended with an error: {error}");
        if let Err(record_error) = self.recorder.failed(&Error::Provider(message)).await {
            tracing::warn!(call_id = self.recorder.call_id(), %record_error, "failed to record official Codex stream failure");
        }
    }

    pub(crate) async fn on_cancelled(&mut self) {
        if self.recorder.is_finished() {
            return;
        }
        tracing::warn!(
            call_id = self.recorder.call_id(),
            status = self.status.as_u16(),
            content_type = ?self.content_type,
            mode = ?self.mode,
            saw_done = self.saw_done,
            terminal = self.terminal,
            "official Codex response stream cancelled before reaching a terminal event"
        );
        if let Err(error) = self.recorder.cancelled().await {
            tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to mark official Codex call cancelled");
        }
    }

    async fn process_sse_frames(&mut self, frames: Vec<SsePayload>) {
        for frame in frames {
            if self.terminal {
                break;
            }
            match frame {
                SsePayload::Done => {
                    self.saw_done = true;
                }
                SsePayload::Data(raw) => {
                    let Ok(value) = serde_json::from_str::<Value>(&raw) else {
                        continue;
                    };
                    self.handle_sse_value(&value).await;
                }
            }
        }
    }

    async fn handle_sse_value(&mut self, value: &Value) {
        if let Err(error) = super::upstream::record_event(&self.recorder, value).await {
            if value.get("type").and_then(Value::as_str) == Some("error")
                || self.recorder.is_finished()
            {
                self.terminal = true;
            } else {
                tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to record official Codex SSE event");
            }
            return;
        }
        if let Some(response) = super::upstream::terminal_response(value) {
            if let Err(error) = super::upstream::record_response(
                &self.recorder,
                response,
                ProviderType::OpenAiResponses,
            )
            .await
            {
                if !self.recorder.is_finished() {
                    tracing::warn!(call_id = self.recorder.call_id(), %error, "failed to record official Codex terminal response");
                }
            }
            self.terminal = true;
        } else if matches!(
            value.get("type").and_then(Value::as_str),
            Some("response.completed" | "response.incomplete")
        ) {
            self.saw_done = true;
        }
    }
}

impl Drop for OfficialResponseObserver {
    fn drop(&mut self) {
        if !self.recorder.is_finished() {
            tracing::warn!(
                call_id = self.recorder.call_id(),
                status = self.status.as_u16(),
                content_type = ?self.content_type,
                mode = ?self.mode,
                saw_done = self.saw_done,
                terminal = self.terminal,
                "official Codex response stream dropped before completing"
            );
        }
    }
}

fn trim_ascii_start(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|byte| !byte.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    &bytes[start..]
}

fn detect_stream_mode(buffer: &[u8]) -> Option<StreamMode> {
    let trimmed = trim_ascii_start(buffer);
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(b"{") || trimmed.starts_with(b"[") {
        return Some(StreamMode::Plain);
    }
    const SSE_PREFIXES: [&[u8]; 3] = [b"event:", b"data:", b":"];
    for prefix in SSE_PREFIXES {
        if trimmed.starts_with(prefix) {
            return Some(StreamMode::Sse);
        }
        if prefix.starts_with(trimmed) {
            return None;
        }
    }
    Some(StreamMode::Plain)
}

fn summarize_error_body(status: StatusCode, body: &[u8]) -> String {
    let prefix = format!("official Codex HTTP {}", status.as_u16());
    if body.is_empty() {
        return prefix;
    }
    if let Ok(value) = serde_json::from_slice::<Value>(body) {
        for pointer in ["/error/message", "/detail", "/message"] {
            if let Some(msg) = value
                .pointer(pointer)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|msg| !msg.is_empty())
            {
                let snippet: String = msg.chars().take(240).collect();
                return format!("{prefix}: {snippet}");
            }
        }
    }
    let text = String::from_utf8_lossy(body);
    let trimmed = text.trim();
    if trimmed.is_empty() {
        prefix
    } else {
        let snippet: String = trimmed.chars().take(240).collect();
        format!("{prefix}: {snippet}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_url_appends_one_responses_segment() {
        assert_eq!(
            target_url("https://chatgpt.com/backend-api/codex/"),
            "https://chatgpt.com/backend-api/codex/responses"
        );
        assert_eq!(
            target_url("http://127.0.0.1:1234/v1"),
            "http://127.0.0.1:1234/v1/responses"
        );
    }

    #[test]
    fn the_local_gateway_header_never_reaches_the_official_backend() {
        assert!(should_skip_request_header(&HeaderName::from_static(
            LOCAL_HEADER
        )));
        assert!(!should_skip_request_header(&HeaderName::from_static(
            "authorization"
        )));
        assert!(!should_skip_request_header(&HeaderName::from_static(
            "chatgpt-account-id"
        )));
    }

    #[test]
    fn sanitize_headers_strips_credentials_and_local_gateway_token() {
        let mut headers = HeaderMap::new();
        headers.insert("authorization", "Bearer secret".parse().unwrap());
        headers.insert("chatgpt-account-id", "acct-123".parse().unwrap());
        headers.insert("cookie", "session=secret".parse().unwrap());
        headers.insert(LOCAL_HEADER, "local-secret".parse().unwrap());
        headers.insert("content-type", "application/json".parse().unwrap());
        headers.insert("x-codex-thread-id", "thread-1".parse().unwrap());

        let sanitized = sanitize_headers(&headers);
        let obj = sanitized.as_object().unwrap();
        assert!(!obj.contains_key("authorization"));
        assert!(!obj.contains_key("chatgpt-account-id"));
        assert!(!obj.contains_key("cookie"));
        assert!(!obj.contains_key(LOCAL_HEADER));
        assert_eq!(obj["content-type"], "application/json");
        assert_eq!(obj["x-codex-thread-id"], "thread-1");
    }

    #[tokio::test]
    async fn official_observer_parses_real_chatgpt_codex_sse_chunks_without_eof() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let call_id = "codex-official:replay-test";
        let recorder = CallRecorder::start(
            store.clone(),
            crate::model::NewLlmCall {
                purpose: crate::model::CallPurpose::Chat,
                client_source: crate::model::CallClient::Codex,
                route: crate::model::CallRoute::Official,
                call_id: call_id.into(),
                run_id: call_id.into(),
                conversation_id: "conv".into(),
                provider_call_index: 0,
                model_hash: None,
                provider_type: ProviderType::OpenAiResponses,
                provider_url: CHATGPT_CODEX_BASE_URL.into(),
                request_type: ProviderType::OpenAiResponses,
                request_url: target_url(CHATGPT_CODEX_BASE_URL),
                model_id: "gpt-6-luna".into(),
                display_name: "GPT-6-Luna".into(),
                reasoning_effort: Some("high".into()),
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::CONTENT_TYPE,
            "text/event-stream; charset=utf-8".parse().unwrap(),
        );
        let mut obs = OfficialResponseObserver::new(recorder, StatusCode::OK, &headers);
        let chunks: &[&[u8]] = &[
            r#"event: response.created
data: {"type":"response.created","sequence_number":0,"response":{"id":"resp_1","status":"in_progress","text":"#.as_bytes(),
            r#"{"format":{"type":"text"}}}}

event: response.in_progress
data: {"type":"response.in_progress","sequence_number":1,"response":{"id":"resp_1","status":"#.as_bytes(),
            r#""in_progress"}}

"#.as_bytes(),
            r#"event: response.output_text.delta
data: {"type":"response.output_text.delta","delta":"你好"}

"#.as_bytes(),
            r#"event: response.completed
data: {"type":"response.completed","sequence_number":12,"response":{"id":"resp_1","status":"completed","output":[],"usage":{"input_tokens":17591,"input_tokens_details":{"cached_tokens":0},"output_tokens":8,"output_tokens_details":{"reasoning_tokens":0},"total_tokens":17599}}}

"#.as_bytes(),
        ];
        for chunk in chunks {
            obs.on_chunk(chunk).await;
        }
        // 刻意不调 on_eof()，模拟客户端收到 response.completed 后立刻关闭连接
        obs.on_cancelled().await;
        let call = store.llm_call(call_id).await.unwrap().unwrap();
        assert_eq!(call.status, "completed");
        assert!(call.first_text_at_ms.is_some());
        assert_eq!(call.input_tokens, Some(17591));
        assert_eq!(call.output_tokens, Some(8));
        assert_eq!(call.total_tokens, Some(17599));
    }

    #[tokio::test]
    async fn official_observer_sniffs_sse_when_content_type_header_is_missing() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        let call_id = "codex-official:sniff-test";
        let recorder = CallRecorder::start(
            store.clone(),
            crate::model::NewLlmCall {
                purpose: crate::model::CallPurpose::Chat,
                client_source: crate::model::CallClient::Codex,
                route: crate::model::CallRoute::Official,
                call_id: call_id.into(),
                run_id: call_id.into(),
                conversation_id: "conv".into(),
                provider_call_index: 0,
                model_hash: None,
                provider_type: ProviderType::OpenAiResponses,
                provider_url: CHATGPT_CODEX_BASE_URL.into(),
                request_type: ProviderType::OpenAiResponses,
                request_url: target_url(CHATGPT_CODEX_BASE_URL),
                model_id: "gpt-6-luna".into(),
                display_name: "GPT-6-Luna".into(),
                reasoning_effort: Some("high".into()),
                fast: false,
                message_count: 1,
                tool_count: 0,
                detailed: false,
            },
        )
        .await
        .unwrap();
        let headers = HeaderMap::new();
        let mut obs = OfficialResponseObserver::new(recorder, StatusCode::OK, &headers);
        obs.on_chunk(
            r#"event: response.output_text.delta
data: {"type":"response.output_text.delta","delta":"你好"}

"#
            .as_bytes(),
        )
        .await;
        obs.on_chunk(
            r#"event: response.completed
data: {"type":"response.completed","sequence_number":2,"response":{"id":"resp_2","status":"completed","output":[],"usage":{"input_tokens":100,"input_tokens_details":{"cached_tokens":40,"cache_write_tokens":10},"output_tokens":20,"output_tokens_details":{"reasoning_tokens":5},"total_tokens":120}}}

"#
            .as_bytes(),
        )
        .await;
        let call = store.llm_call(call_id).await.unwrap().unwrap();
        assert_eq!(call.status, "completed");
        assert!(call.first_text_at_ms.is_some());
        assert_eq!(call.input_tokens, Some(100));
        assert_eq!(call.cache_read_tokens, Some(40));
        assert_eq!(call.cache_write_tokens, Some(10));
        assert_eq!(call.output_tokens, Some(20));
        assert_eq!(call.reasoning_tokens, Some(5));
        assert_eq!(call.total_tokens, Some(120));
    }

    #[test]
    fn sse_frame_observer_reassembles_split_utf8_and_crlf_events() {
        let mut observer = SseFrameObserver::default();
        let event = "event: response.output_text.delta\r\ndata: {\"type\":\"response.output_text.delta\",\"delta\":\"你好世界\"}\r\n\r\n";
        let bytes = event.as_bytes();
        let mid = bytes.iter().position(|&b| b == 0xe4).unwrap() + 1;

        assert!(observer.push(&bytes[..mid]).is_empty());
        let first = observer.push(&bytes[mid..]);
        assert_eq!(
            first,
            vec![SsePayload::Data(
                r#"{"type":"response.output_text.delta","delta":"你好世界"}"#.into()
            )]
        );

        assert!(observer.push(b": keepalive\n\ndata: [DONE]\n").is_empty());
        assert_eq!(observer.finish(), vec![SsePayload::Done]);
    }

    #[test]
    fn strip_byok_replay_content_removes_only_byok_envelopes_and_keeps_summary() {
        let byok_cipher = format!(
            "{}eyJvd25lciI6ImFiYyJ9",
            crate::codex::bridge::REPLAY_PREFIX
        );
        let body = serde_json::json!({
            "model": "gpt-6-luna",
            "input": [
                {"type": "message", "role": "user", "content": "hi"},
                {
                    "type": "reasoning",
                    "id": "rs_byok_summary",
                    "summary": [{"type": "summary_text", "text": "visible thought"}],
                    "content": null,
                    "encrypted_content": byok_cipher
                },
                {
                    "type": "reasoning",
                    "id": "rs_byok_empty",
                    "summary": [],
                    "content": null,
                    "encrypted_content": byok_cipher
                },
                {
                    "type": "reasoning",
                    "id": "rs_official",
                    "summary": [],
                    "encrypted_content": "gAAAAAB-official-cipher"
                }
            ]
        });

        let (sanitized, count) = strip_byok_replay_content(&body).unwrap();
        assert_eq!(count, 2);
        let items = sanitized["input"].as_array().unwrap();
        // 空壳 BYOK reasoning 已移除，带 summary 的项仅移除 encrypted_content 与第三方 id，官方密文原样保留。
        assert_eq!(items.len(), 3);
        assert_eq!(items[0]["role"], "user");
        assert!(items[1].get("id").is_none());
        assert!(items[1].get("encrypted_content").is_none());
        assert_eq!(items[1]["summary"][0]["text"], "visible thought");
        assert_eq!(items[2]["id"], "rs_official");
        assert_eq!(items[2]["encrypted_content"], "gAAAAAB-official-cipher");

        // 纯官方请求零拷贝跳过（返回 None）。
        let pure_official = serde_json::json!({
            "model": "gpt-6-luna",
            "input": [
                {"type": "reasoning", "id": "rs_official", "summary": [], "encrypted_content": "gAAAAAB-official"}
            ]
        });
        assert!(strip_byok_replay_content(&pure_official).is_none());
    }

    #[test]
    fn retry_body_after_opaque_error_handles_foreign_cipher_then_bare_reasoning() {
        let invalid_err = br#"{"error":{"code":"invalid_encrypted_content","message":"The encrypted content for item rs_1 could not be verified."}}"#;
        let unrelated_err =
            br#"{"error":{"code":"invalid_request_error","message":"missing model field"}}"#;
        let param_mention_err = br#"{"error":{"code":"unsupported_parameter","message":"Parameter reasoning.encrypted_content is not allowed on this route"}}"#;

        let with_foreign = serde_json::json!({
            "model": "gpt-6-luna",
            "input": [
                {"type": "message", "role": "user", "content": "q1"},
                {"type": "reasoning", "id": "rs_foreign", "summary": [{"type": "summary_text", "text": "s"}], "encrypted_content": "gAAAAAB-old-acct"},
                {"type": "reasoning", "id": "rs_empty", "summary": [], "encrypted_content": "gAAAAAB-old-acct-2"},
                {"type": "message", "role": "assistant", "content": "a1"}
            ]
        });
        // 普通 400 或仅在参数校验文案里提到 encrypted_content 的 400 均不触发重试。
        assert!(retry_body_after_opaque_error(&with_foreign, unrelated_err).is_none());
        assert!(retry_body_after_opaque_error(&with_foreign, param_mention_err).is_none());
        assert!(is_opaque_reasoning_error(
            br#"{"error":{"message":"reasoning `encrypted_content` was not issued to this caller"}}"#
        ));

        // 第 1 次重试：剥离所有残余 encrypted_content，保留带 summary 的项与全部对话。
        let (step1, action1) = retry_body_after_opaque_error(&with_foreign, invalid_err).unwrap();
        assert_eq!(action1, "stripped_encrypted_content");
        let items1 = step1["input"].as_array().unwrap();
        assert_eq!(items1.len(), 3);
        assert!(items1[1].get("encrypted_content").is_none());
        assert_eq!(items1[1]["summary"][0]["text"], "s");

        // 若剥完密文仍报同类错误（如无状态校验拒绝无密文 reasoning 项），第 2 步移除无密文 reasoning 项。
        let (step2, action2) = retry_body_after_opaque_error(&step1, invalid_err).unwrap();
        assert_eq!(action2, "dropped_bare_reasoning");
        let items2 = step2["input"].as_array().unwrap();
        assert_eq!(items2.len(), 2);
        assert_eq!(items2[0]["role"], "user");
        assert_eq!(items2[1]["role"], "assistant");

        // 已经没有可剥离项后不再重试。
        assert!(retry_body_after_opaque_error(&step2, invalid_err).is_none());
    }

    #[tokio::test]
    async fn zstd_endpoint_filter_compression_reuse_and_rejection_classifier() {
        assert!(accepts_zstd_request(
            "https://chatgpt.com/backend-api/codex"
        ));
        assert!(accepts_zstd_request(
            "https://CHATGPT.COM/backend-api/codex/"
        ));
        assert!(!accepts_zstd_request("http://127.0.0.1:1234"));
        assert!(!accepts_zstd_request(
            "http://chatgpt.com/backend-api/codex"
        ));
        assert!(!accepts_zstd_request(
            "https://example.com/backend-api/codex"
        ));

        let cancel = tokio_util::sync::CancellationToken::new();
        let small = Bytes::from(vec![b'a'; 1024]);
        assert_eq!(
            prepare_zstd_payload(&small, None, &cancel).await,
            Some(None)
        );

        let large = Bytes::from(vec![b'b'; 80 * 1024]);
        let sentinel = Bytes::from_static(b"reused-zstd-bytes");
        assert_eq!(
            prepare_zstd_payload(&large, Some(&sentinel), &cancel).await,
            Some(Some(sentinel.clone()))
        );

        let compressed = prepare_zstd_payload(&large, None, &cancel)
            .await
            .unwrap()
            .unwrap();
        assert!(compressed.len() < large.len());
        let decoded = zstd::stream::decode_all(std::io::Cursor::new(compressed.as_ref())).unwrap();
        assert_eq!(decoded.as_slice(), large.as_ref());

        assert!(is_compression_rejection(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            b""
        ));
        assert!(is_compression_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"detail":"Bad Request"}"#
        ));
        assert!(is_compression_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":{"message":"failed to decompress zstd body"}}"#
        ));
        assert!(is_compression_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":"unsupported content encoding: zstd"}"#
        ));
        assert!(is_compression_rejection(
            StatusCode::BAD_REQUEST,
            b"failed to decompress request body"
        ));
        assert!(is_compression_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":{"code":"bad_request"},"detail":"invalid content-encoding"}"#
        ));
        assert!(!is_compression_rejection(
            StatusCode::BAD_REQUEST,
            br#"{"error":{"code":"invalid_request_error","message":"missing model"}}"#
        ));
        assert!(!is_compression_rejection(
            StatusCode::INTERNAL_SERVER_ERROR,
            br#"{"detail":"Bad Request"}"#
        ));

        let unique_thread = format!("thread-plain-{}", uuid::Uuid::new_v4());
        assert!(!session_uses_plain(None));
        assert!(!session_uses_plain(Some("")));
        remember_plain_session(None);
        remember_plain_session(Some("   "));
        assert!(!session_uses_plain(Some(&unique_thread)));
        remember_plain_session(Some(&unique_thread));
        assert!(session_uses_plain(Some(&unique_thread)));
    }
}
