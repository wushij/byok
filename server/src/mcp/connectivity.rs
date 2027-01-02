//! MCP 服务连通性探测：仅执行轻量 JSON-RPC 2.0 `initialize` 握手，不调用任何工具。
//!
//! 设计原则：
//! - 零新增重型依赖：复用现有 `tokio::process` 与 `reqwest`；
//! - 严格防泄露：不回传、不记录原始 `headers`、`env`、`args` 或含凭据 URL，仅输出结构化状态与错误码；
//! - 进程树清理：stdio 握手结束、超时或取消时终结整棵子进程树（Windows 使用 `taskkill /F /T /PID`）；
//! - 同源保护：禁用 HTTP 重定向，旧版 SSE 的 `endpoint` 必须与初始 URL 同源。

use std::{
    collections::HashMap,
    convert::Infallible,
    io::ErrorKind,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    process::Stdio,
    sync::{LazyLock, Mutex},
    task::{Context, Poll},
    time::{Duration, Instant},
};

use axum::response::sse::Event;
use futures_util::{stream::Stream, StreamExt};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, Semaphore},
};
use tokio_util::sync::CancellationToken;
use url::Url;
use uuid::Uuid;

use crate::store::Store;

use super::validation::{normalize_server_spec, spec_transport_type, validate_server_spec};

/// 单条服务握手超时上限（排队等待信号量不计入）。
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
/// 信号量排队等待上限，避免队头阻塞拖垮并发请求。
const QUEUE_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
/// 全局最大并发探测数（跨批次共享）。
const MAX_CONCURRENT_CHECKS: usize = 3;
/// 单行/单包最大读取字节上限，防止异常输出拖垮内存。
const MAX_PAYLOAD_BYTES: usize = 1024 * 1024;
/// 旧版 SSE 等待 `endpoint` 事件时允许读取的最大字节数。
const MAX_SSE_PREAMBLE_BYTES: usize = 256 * 1024;
const MCP_PROTOCOL_VERSION: &str = "2025-03-26";
const INITIALIZE_ID: i64 = 1;

static CHECK_PERMITS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_CHECKS);
static BATCHES: LazyLock<Mutex<HashMap<String, CancellationToken>>> =
    LazyLock::new(Default::default);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityStatus {
    Connected,
    AuthRequired,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityReason {
    CommandNotFound,
    ProcessExited,
    Timeout,
    InvalidSpec,
    InvalidUrl,
    DnsOrConnect,
    TlsError,
    CrossOriginBlocked,
    Unauthorized,
    Forbidden,
    HttpError,
    ProtocolError,
    Cancelled,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConnectivityResult {
    pub batch_id: String,
    pub server_id: String,
    pub status: ConnectivityStatus,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<ConnectivityReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConnectivityStarted {
    pub batch_id: String,
    pub total: usize,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ConnectivitySummary {
    pub batch_id: String,
    pub connected: usize,
    pub auth_required: usize,
    pub failed: usize,
    pub cancelled: usize,
}

#[derive(Clone, Debug)]
pub struct ProbeTarget {
    pub server_id: String,
    pub server_config: Value,
}

#[derive(Debug, Default, Deserialize)]
pub struct CheckMcpRequest {
    #[serde(default)]
    pub server_ids: Option<Vec<String>>,
    #[serde(default)]
    pub include_disabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct CheckMcpSpecRequest {
    pub server_config: Value,
}

#[derive(Debug)]
struct HandshakeOutcome {
    status: ConnectivityStatus,
    server_name: Option<String>,
    server_version: Option<String>,
    reason_code: Option<ConnectivityReason>,
    http_status: Option<u16>,
}

impl HandshakeOutcome {
    fn connected(server_name: Option<String>, server_version: Option<String>) -> Self {
        Self {
            status: ConnectivityStatus::Connected,
            server_name,
            server_version,
            reason_code: None,
            http_status: None,
        }
    }

    fn auth_required(reason: ConnectivityReason, http_status: u16) -> Self {
        Self {
            status: ConnectivityStatus::AuthRequired,
            server_name: None,
            server_version: None,
            reason_code: Some(reason),
            http_status: Some(http_status),
        }
    }

    fn failed(reason: ConnectivityReason, http_status: Option<u16>) -> Self {
        Self {
            status: ConnectivityStatus::Failed,
            server_name: None,
            server_version: None,
            reason_code: Some(reason),
            http_status,
        }
    }

    fn cancelled() -> Self {
        Self {
            status: ConnectivityStatus::Cancelled,
            server_name: None,
            server_version: None,
            reason_code: Some(ConnectivityReason::Cancelled),
            http_status: None,
        }
    }
}

#[derive(Deserialize)]
struct ConnectionSpec {
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: HashMap<String, String>,
    cwd: Option<String>,
    url: Option<String>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

/// SSE 输出流守卫：客户端断开连接或流被丢弃时立刻触发取消并清理登记表。
pub struct BatchSseStream {
    batch_id: String,
    cancel: CancellationToken,
    rx: mpsc::Receiver<Event>,
}

impl Stream for BatchSseStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx).map(|opt| opt.map(Ok))
    }
}

impl Drop for BatchSseStream {
    fn drop(&mut self) {
        self.cancel.cancel();
        remove_batch(&self.batch_id);
    }
}

fn remove_batch(batch_id: &str) {
    let mut map = BATCHES.lock().unwrap_or_else(|poison| poison.into_inner());
    map.remove(batch_id);
}

/// 显式取消指定批次（与 SSE 流断开双保险）。
pub fn cancel_batch(batch_id: &str) {
    let token = {
        let mut map = BATCHES.lock().unwrap_or_else(|poison| poison.into_inner());
        map.remove(batch_id)
    };
    if let Some(cancel) = token {
        cancel.cancel();
    }
}

/// 启动一批连通性探测并以 SSE 流逐条推送结果。
pub fn start_batch_stream(store: Store, targets: Vec<ProbeTarget>) -> BatchSseStream {
    let batch_id = Uuid::new_v4().to_string();
    let cancel = CancellationToken::new();
    let total = targets.len();
    {
        let mut map = BATCHES.lock().unwrap_or_else(|poison| poison.into_inner());
        map.insert(batch_id.clone(), cancel.clone());
    }
    let (tx, rx) = mpsc::channel(32);
    let task_batch_id = batch_id.clone();
    let task_cancel = cancel.clone();

    tokio::spawn(async move {
        let started_data = serde_json::to_string(&ConnectivityStarted {
            batch_id: task_batch_id.clone(),
            total,
        })
        .unwrap_or_default();
        if tx
            .send(Event::default().event("started").data(started_data))
            .await
            .is_err()
        {
            task_cancel.cancel();
            remove_batch(&task_batch_id);
            return;
        }

        let mut summary = ConnectivitySummary {
            batch_id: task_batch_id.clone(),
            ..Default::default()
        };

        let mut stream = futures_util::stream::iter(targets.into_iter().map(|target| {
            let cancel = task_cancel.clone();
            let bid = task_batch_id.clone();
            let store = store.clone();
            async move {
                probe_target_with_permit(bid, target, CHECK_TIMEOUT, cancel, Some(&store)).await
            }
        }))
        .buffer_unordered(MAX_CONCURRENT_CHECKS);

        while let Some(result) = stream.next().await {
            match result.status {
                ConnectivityStatus::Connected => summary.connected += 1,
                ConnectivityStatus::AuthRequired => summary.auth_required += 1,
                ConnectivityStatus::Failed => summary.failed += 1,
                ConnectivityStatus::Cancelled => summary.cancelled += 1,
            }
            if let Ok(data) = serde_json::to_string(&result) {
                if tx
                    .send(Event::default().event("result").data(data))
                    .await
                    .is_err()
                {
                    task_cancel.cancel();
                    break;
                }
            }
            if task_cancel.is_cancelled() {
                break;
            }
        }

        if let Ok(data) = serde_json::to_string(&summary) {
            let _ = tx.send(Event::default().event("done").data(data)).await;
        }
        remove_batch(&task_batch_id);
    });

    BatchSseStream {
        batch_id,
        cancel,
        rx,
    }
}

/// 单条草稿配置预检（不依赖数据库记录，供添加/编辑弹窗保存前验证）。
pub async fn check_single_spec(
    store: &Store,
    server_config: Value,
    cancel: CancellationToken,
) -> ConnectivityResult {
    let target = ProbeTarget {
        server_id: "__draft__".into(),
        server_config,
    };
    probe_target_with_permit(
        Uuid::new_v4().to_string(),
        target,
        CHECK_TIMEOUT,
        cancel,
        Some(store),
    )
    .await
}

async fn probe_target_with_permit(
    batch_id: String,
    target: ProbeTarget,
    timeout: Duration,
    cancel: CancellationToken,
    store: Option<&Store>,
) -> ConnectivityResult {
    let _permit = tokio::select! {
        _ = cancel.cancelled() => {
            return build_result(batch_id, target.server_id, 0, HandshakeOutcome::cancelled());
        }
        acquired = tokio::time::timeout(QUEUE_WAIT_TIMEOUT, CHECK_PERMITS.acquire()) => {
            match acquired {
                Ok(Ok(p)) => p,
                Ok(Err(_)) => {
                    return build_result(batch_id, target.server_id, 0, HandshakeOutcome::cancelled());
                }
                Err(_) => {
                    return build_result(
                        batch_id,
                        target.server_id,
                        0,
                        HandshakeOutcome::failed(ConnectivityReason::Timeout, None),
                    );
                }
            }
        }
    };
    if cancel.is_cancelled() {
        return build_result(batch_id, target.server_id, 0, HandshakeOutcome::cancelled());
    }
    let started = Instant::now();
    let outcome = tokio::select! {
        _ = cancel.cancelled() => HandshakeOutcome::cancelled(),
        timed = tokio::time::timeout(timeout, probe_spec(target.server_config, store)) => {
            match timed {
                Ok(result) => result,
                Err(_) => HandshakeOutcome::failed(ConnectivityReason::Timeout, None),
            }
        }
    };
    let latency_ms = started.elapsed().as_millis() as u64;
    build_result(batch_id, target.server_id, latency_ms, outcome)
}

fn build_result(
    batch_id: String,
    server_id: String,
    latency_ms: u64,
    outcome: HandshakeOutcome,
) -> ConnectivityResult {
    ConnectivityResult {
        batch_id,
        server_id,
        status: outcome.status,
        latency_ms,
        server_name: outcome.server_name,
        server_version: outcome.server_version,
        reason_code: outcome.reason_code,
        http_status: outcome.http_status,
    }
}

async fn probe_spec(raw: Value, store: Option<&Store>) -> HandshakeOutcome {
    if validate_server_spec(&raw).is_err() {
        return HandshakeOutcome::failed(ConnectivityReason::InvalidSpec, None);
    }
    let normalized = normalize_server_spec(&raw);
    let transport = spec_transport_type(&normalized);
    let spec: ConnectionSpec = match serde_json::from_value(normalized) {
        Ok(spec) => spec,
        Err(_) => return HandshakeOutcome::failed(ConnectivityReason::InvalidSpec, None),
    };
    match transport {
        "stdio" => probe_stdio(spec).await,
        "http" => probe_http(spec, store).await,
        "sse" => probe_sse(spec, store).await,
        _ => HandshakeOutcome::failed(ConnectivityReason::InvalidSpec, None),
    }
}

fn initialize_payload() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": INITIALIZE_ID,
        "method": "initialize",
        "params": {
            "protocolVersion": MCP_PROTOCOL_VERSION,
            "capabilities": {},
            "clientInfo": {
                "name": "byok-connectivity",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    })
}

fn initialized_notification() -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    })
}

fn parse_initialize_message(line: &str) -> Option<HandshakeOutcome> {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return None;
    }
    let value: Value = serde_json::from_str(trimmed).ok()?;
    let id_matches = match value.get("id") {
        Some(Value::Number(num)) => num.as_i64() == Some(INITIALIZE_ID),
        Some(Value::String(text)) => text == "1",
        _ => false,
    };
    if !id_matches {
        return None;
    }
    if value.get("error").is_some() {
        return Some(HandshakeOutcome::failed(
            ConnectivityReason::ProtocolError,
            None,
        ));
    }
    let result = value.get("result")?.as_object()?;
    let protocol_ok = result
        .get("protocolVersion")
        .and_then(Value::as_str)
        .is_some_and(|v| !v.is_empty());
    let server_info = result.get("serverInfo").and_then(Value::as_object);
    if !protocol_ok && server_info.is_none() {
        return Some(HandshakeOutcome::failed(
            ConnectivityReason::ProtocolError,
            None,
        ));
    }
    let server_name = server_info
        .and_then(|info| info.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(80).collect());
    let server_version = server_info
        .and_then(|info| info.get("version"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.chars().take(48).collect());
    Some(HandshakeOutcome::connected(server_name, server_version))
}

/// 带上限的异步行读取，避免失控服务输出无限字节导致 OOM。
async fn read_line_bounded<R: AsyncRead + Unpin>(
    reader: &mut BufReader<R>,
    max_bytes: usize,
) -> std::io::Result<Option<String>> {
    let mut buf = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return if buf.is_empty() {
                Ok(None)
            } else {
                Ok(Some(String::from_utf8_lossy(&buf).into_owned()))
            };
        }
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if buf.len() + take > max_bytes {
                return Err(std::io::Error::new(
                    ErrorKind::InvalidData,
                    "MCP response line exceeded limit",
                ));
            }
            buf.extend_from_slice(&available[..take]);
            reader.consume(take);
            return Ok(Some(String::from_utf8_lossy(&buf).into_owned()));
        }
        let len = available.len();
        if buf.len() + len > max_bytes {
            return Err(std::io::Error::new(
                ErrorKind::InvalidData,
                "MCP response line exceeded limit",
            ));
        }
        buf.extend_from_slice(available);
        reader.consume(len);
    }
}

/// 子进程树守卫：无论正常结束、失败、超时还是任务被取消，Drop 时都会清理整棵进程树。
struct ProbeProcessGuard {
    child: Option<Child>,
    pid: Option<u32>,
    cleaned: bool,
}

impl ProbeProcessGuard {
    fn new(child: Child) -> Self {
        let pid = child.id();
        Self {
            child: Some(child),
            pid,
            cleaned: false,
        }
    }

    async fn shutdown(mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let pid = self.pid;
        let child = self.child.take();
        shutdown_process_tree(pid, child).await;
    }
}

impl Drop for ProbeProcessGuard {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        self.cleaned = true;
        let pid = self.pid;
        let Some(mut child) = self.child.take() else {
            return;
        };
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                shutdown_process_tree(pid, Some(child)).await;
            });
        } else {
            // 脱离 Tokio runtime 上下文时绝不调 tokio::spawn，直接触发 start_kill 防止 panic。
            let _ = child.start_kill();
        }
    }
}

async fn shutdown_process_tree(pid: Option<u32>, mut child: Option<Child>) {
    // 先等待树杀辅助进程完成，避免 Windows taskkill 尚未遍历子进程树父进程就被杀断、
    // 也避免 Unix 上丢弃 kill 子进程句柄留下僵尸进程。
    if let Some(pid) = pid {
        kill_process_tree_and_wait(pid).await;
    }
    if let Some(child) = child.as_mut() {
        let _ = child.start_kill();
    }
    if let Some(mut child) = child {
        let _ = tokio::time::timeout(Duration::from_secs(2), child.wait()).await;
    }
}

async fn kill_process_tree_and_wait(pid: u32) {
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new("taskkill");
        cmd.args(["/F", "/T", "/PID", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW);
        let _ = tokio::time::timeout(Duration::from_secs(2), cmd.status()).await;
    }
    #[cfg(unix)]
    {
        let mut cmd = Command::new("kill");
        cmd.args(["-9", &format!("-{pid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let _ = tokio::time::timeout(Duration::from_secs(2), cmd.status()).await;
    }
}

#[cfg(windows)]
fn normalize_windows_env(env: &HashMap<String, String>) -> Vec<(String, String)> {
    use std::collections::BTreeMap;
    // 按小写键排序并折叠重复，避免 HashMap 随机迭代顺序导致 PATH/PATHEXT 不一致。
    let mut entries: Vec<(&String, &String)> = env.iter().collect();
    entries.sort_by(|a, b| a.0.cmp(b.0));
    let mut normalized: BTreeMap<String, (String, String)> = BTreeMap::new();
    for (k, v) in entries {
        normalized.insert(k.to_ascii_lowercase(), (k.clone(), v.clone()));
    }
    normalized.into_values().collect()
}

#[cfg(windows)]
fn resolve_windows_command(
    program: &str,
    cwd: Option<&str>,
    normalized_env: &[(String, String)],
) -> std::path::PathBuf {
    use std::path::PathBuf;
    let path = PathBuf::from(program);
    let pathext_raw = normalized_env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATHEXT"))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("PATHEXT").ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| ".COM;.EXE;.BAT;.CMD".to_string());
    let exts: Vec<String> = pathext_raw
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
        .collect();
    let has_exec_ext = path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        exts.iter()
            .any(|allowed| allowed == &e.to_ascii_lowercase())
    });

    let has_separator = !path.is_absolute() && path.components().count() > 1;
    let base_dirs: Vec<PathBuf> = if path.is_absolute() {
        vec![PathBuf::new()]
    } else if has_separator {
        let base = cwd
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .unwrap_or_default();
        vec![base]
    } else {
        let path_env = normalized_env
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
            .map(|(_, v)| std::ffi::OsString::from(v))
            .or_else(|| std::env::var_os("PATH"))
            .unwrap_or_default();
        std::env::split_paths(&path_env).collect()
    };

    if has_exec_ext {
        for dir in &base_dirs {
            let candidate = dir.join(&path);
            if candidate.is_file() {
                return candidate;
            }
        }
        return if has_separator {
            base_dirs[0].join(&path)
        } else {
            path
        };
    }

    for dir in &base_dirs {
        let raw_candidate = dir.join(&path);
        if raw_candidate.is_file() {
            return raw_candidate;
        }
        for ext in &exts {
            let mut file_name = raw_candidate.as_os_str().to_os_string();
            file_name.push(".");
            file_name.push(ext);
            let candidate = PathBuf::from(file_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    if has_separator {
        base_dirs[0].join(&path)
    } else {
        path
    }
}

async fn probe_stdio(spec: ConnectionSpec) -> HandshakeOutcome {
    let program = match spec
        .command
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(cmd) => cmd,
        None => return HandshakeOutcome::failed(ConnectivityReason::InvalidSpec, None),
    };
    let cwd = spec.cwd.as_deref().map(str::trim).filter(|s| !s.is_empty());
    #[cfg(windows)]
    let (resolved_program, normalized_env) = {
        let normalized_env = normalize_windows_env(&spec.env);
        let resolved = resolve_windows_command(program, cwd, &normalized_env);
        (resolved, normalized_env)
    };
    #[cfg(windows)]
    let mut command = Command::new(resolved_program);
    #[cfg(not(windows))]
    let mut command = Command::new(program);

    command
        .args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    command.envs(normalized_env);
    #[cfg(not(windows))]
    command.envs(&spec.env);

    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }

    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(unix)]
    {
        command.process_group(0);
    }

    let child = match command.spawn() {
        Ok(child) => child,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return HandshakeOutcome::failed(ConnectivityReason::CommandNotFound, None);
        }
        Err(_) => return HandshakeOutcome::failed(ConnectivityReason::ProcessExited, None),
    };

    let mut guard = ProbeProcessGuard::new(child);
    let outcome = {
        let Some(child) = guard.child.as_mut() else {
            return HandshakeOutcome::failed(ConnectivityReason::ProcessExited, None);
        };
        let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return HandshakeOutcome::failed(ConnectivityReason::ProcessExited, None);
        };
        let mut init_line = initialize_payload().to_string();
        init_line.push('\n');
        if stdin.write_all(init_line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            HandshakeOutcome::failed(ConnectivityReason::ProcessExited, None)
        } else {
            let mut reader = BufReader::new(stdout);
            loop {
                match read_line_bounded(&mut reader, MAX_PAYLOAD_BYTES).await {
                    Ok(Some(line)) => {
                        if let Some(res) = parse_initialize_message(&line) {
                            if res.status == ConnectivityStatus::Connected {
                                let mut note = initialized_notification().to_string();
                                note.push('\n');
                                let _ = stdin.write_all(note.as_bytes()).await;
                                let _ = stdin.flush().await;
                            }
                            break res;
                        }
                    }
                    Ok(None) => {
                        break HandshakeOutcome::failed(ConnectivityReason::ProcessExited, None);
                    }
                    Err(_) => {
                        break HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
                    }
                }
            }
        }
    };
    guard.shutdown().await;
    outcome
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => v4.is_link_local() || v4.octets()[0] == 0,
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return mapped.is_link_local() || mapped.octets()[0] == 0;
            }
            v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80
        }
    }
}

fn is_loopback_url(url: &Url) -> bool {
    match url.host_str() {
        Some(host) => {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }
        None => false,
    }
}

fn parse_target_url(raw: Option<&str>) -> Result<Url, ConnectivityReason> {
    let url_str = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or(ConnectivityReason::InvalidSpec)?;
    let parsed = Url::parse(url_str).map_err(|_| ConnectivityReason::InvalidUrl)?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return Err(ConnectivityReason::InvalidUrl);
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConnectivityReason::InvalidUrl);
    }
    if let Some(host_str) = parsed.host_str() {
        if let Ok(ip) = host_str.trim_matches(['[', ']']).parse::<IpAddr>() {
            if is_blocked_ip(ip) {
                return Err(ConnectivityReason::InvalidUrl);
            }
        }
    }
    Ok(parsed)
}

async fn resolve_safe_addrs(
    url: &Url,
) -> Result<Option<(String, Vec<SocketAddr>)>, ConnectivityReason> {
    let Some(host) = url.host_str() else {
        return Err(ConnectivityReason::InvalidUrl);
    };
    let clean_host = host.trim_matches(['[', ']']);
    if let Ok(ip) = clean_host.parse::<IpAddr>() {
        return if is_blocked_ip(ip) {
            Err(ConnectivityReason::InvalidUrl)
        } else {
            Ok(None)
        };
    }
    let Some(port) = url.port_or_known_default() else {
        return Err(ConnectivityReason::InvalidUrl);
    };
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((clean_host, port))
        .await
        .map_err(|_| ConnectivityReason::DnsOrConnect)?
        .collect();
    if addrs.is_empty() {
        return Err(ConnectivityReason::DnsOrConnect);
    }
    if addrs.iter().any(|addr| is_blocked_ip(addr.ip())) {
        return Err(ConnectivityReason::InvalidUrl);
    }
    Ok(Some((clean_host.to_string(), addrs)))
}

async fn build_http_client(
    headers: &HashMap<String, String>,
    url: &Url,
    store: Option<&Store>,
) -> Result<reqwest::Client, ConnectivityReason> {
    let mut header_map = HeaderMap::new();
    for (k, v) in headers {
        let lower = k.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "host" | "content-length" | "transfer-encoding" | "connection"
        ) {
            return Err(ConnectivityReason::InvalidSpec);
        }
        let name =
            HeaderName::from_bytes(k.as_bytes()).map_err(|_| ConnectivityReason::InvalidSpec)?;
        let value = HeaderValue::from_str(v).map_err(|_| ConnectivityReason::InvalidSpec)?;
        header_map.insert(name, value);
    }
    let mut builder = if let Some(store) = store {
        crate::network::client_builder(store)
            .await
            .map_err(|_| ConnectivityReason::DnsOrConnect)?
    } else {
        reqwest::Client::builder()
    };
    if is_loopback_url(url) {
        builder = builder.no_proxy();
    } else if let Some((host, addrs)) = resolve_safe_addrs(url).await? {
        builder = builder.resolve_to_addrs(&host, &addrs);
    }
    builder
        .default_headers(header_map)
        .connect_timeout(CHECK_TIMEOUT)
        .timeout(CHECK_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| ConnectivityReason::InvalidSpec)
}

fn classify_reqwest_error(error: &reqwest::Error) -> HandshakeOutcome {
    if error.is_timeout() {
        return HandshakeOutcome::failed(ConnectivityReason::Timeout, None);
    }
    let lower = error.to_string().to_ascii_lowercase();
    if lower.contains("tls")
        || lower.contains("ssl")
        || lower.contains("certificate")
        || lower.contains("handshake")
    {
        return HandshakeOutcome::failed(ConnectivityReason::TlsError, None);
    }
    HandshakeOutcome::failed(ConnectivityReason::DnsOrConnect, None)
}

fn classify_http_status(status: reqwest::StatusCode) -> Option<HandshakeOutcome> {
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Some(HandshakeOutcome::auth_required(
            ConnectivityReason::Unauthorized,
            status.as_u16(),
        ));
    }
    if status == reqwest::StatusCode::FORBIDDEN {
        return Some(HandshakeOutcome::auth_required(
            ConnectivityReason::Forbidden,
            status.as_u16(),
        ));
    }
    if !status.is_success() {
        return Some(HandshakeOutcome::failed(
            ConnectivityReason::HttpError,
            Some(status.as_u16()),
        ));
    }
    None
}

async fn read_response_body_bounded(
    response: reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, ConnectivityReason> {
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let bytes = chunk.map_err(|e| {
            classify_reqwest_error(&e)
                .reason_code
                .unwrap_or(ConnectivityReason::DnsOrConnect)
        })?;
        if out.len() + bytes.len() > max_bytes {
            return Err(ConnectivityReason::ProtocolError);
        }
        out.extend_from_slice(&bytes);
    }
    Ok(out)
}

async fn read_sse_initialize_response(response: reqwest::Response) -> HandshakeOutcome {
    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut data_lines: Vec<String> = Vec::new();
    let mut event_name = String::new();
    let mut data_bytes = 0usize;
    let mut total_bytes = 0usize;
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => return classify_reqwest_error(&e),
        };
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_PAYLOAD_BYTES || buffer.len() + bytes.len() > MAX_PAYLOAD_BYTES {
            return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
        }
        buffer.extend_from_slice(&bytes);
        while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                if (event_name.is_empty() || event_name == "message") && !data_lines.is_empty() {
                    let payload = data_lines.join("\n");
                    data_lines.clear();
                    data_bytes = 0;
                    event_name.clear();
                    if let Some(res) = parse_initialize_message(&payload) {
                        return res;
                    }
                } else {
                    data_lines.clear();
                    data_bytes = 0;
                    event_name.clear();
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("event:") {
                event_name = rest.trim().to_ascii_lowercase();
            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                let piece = rest.trim_start();
                data_bytes = data_bytes.saturating_add(piece.len());
                if data_bytes > MAX_PAYLOAD_BYTES {
                    return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
                }
                data_lines.push(piece.to_owned());
            }
        }
    }
    if (event_name.is_empty() || event_name == "message") && !data_lines.is_empty() {
        let payload = data_lines.join("\n");
        if let Some(res) = parse_initialize_message(&payload) {
            return res;
        }
    }
    HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None)
}

async fn probe_http(spec: ConnectionSpec, store: Option<&Store>) -> HandshakeOutcome {
    let url = match parse_target_url(spec.url.as_deref()) {
        Ok(u) => u,
        Err(reason) => return HandshakeOutcome::failed(reason, None),
    };
    let client = match build_http_client(&spec.headers, &url, store).await {
        Ok(c) => c,
        Err(reason) => return HandshakeOutcome::failed(reason, None),
    };
    let response = match client
        .post(url.clone())
        .header(ACCEPT, "application/json, text/event-stream")
        .header(CONTENT_TYPE, "application/json")
        .json(&initialize_payload())
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => return classify_reqwest_error(&err),
    };
    if let Some(failure) = classify_http_status(response.status()) {
        return failure;
    }
    let session_id = response
        .headers()
        .get("mcp-session-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let is_sse = response
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));

    let outcome = if is_sse {
        read_sse_initialize_response(response).await
    } else {
        match read_response_body_bounded(response, MAX_PAYLOAD_BYTES).await {
            Ok(bytes) => {
                let text = String::from_utf8_lossy(&bytes);
                parse_initialize_message(&text).unwrap_or_else(|| {
                    HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None)
                })
            }
            Err(reason) => HandshakeOutcome::failed(reason, None),
        }
    };

    if let Some(sid) = session_id {
        let client_clone = client.clone();
        let url_clone = url.clone();
        tokio::spawn(async move {
            let _ = client_clone
                .delete(url_clone)
                .header("Mcp-Session-Id", sid)
                .timeout(Duration::from_secs(3))
                .send()
                .await;
        });
    }
    outcome
}

fn is_same_origin(base: &Url, candidate: &Url) -> bool {
    base.username().is_empty()
        && base.password().is_none()
        && candidate.username().is_empty()
        && candidate.password().is_none()
        && base.scheme() == candidate.scheme()
        && base.origin() == candidate.origin()
}

async fn probe_sse(spec: ConnectionSpec, store: Option<&Store>) -> HandshakeOutcome {
    let url = match parse_target_url(spec.url.as_deref()) {
        Ok(u) => u,
        Err(reason) => return HandshakeOutcome::failed(reason, None),
    };
    let client = match build_http_client(&spec.headers, &url, store).await {
        Ok(c) => c,
        Err(reason) => return HandshakeOutcome::failed(reason, None),
    };
    let response = match client
        .get(url.clone())
        .header(ACCEPT, "text/event-stream")
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => return classify_reqwest_error(&err),
    };
    if let Some(failure) = classify_http_status(response.status()) {
        return failure;
    }

    let mut stream = response.bytes_stream();
    let mut buffer = Vec::new();
    let mut event_name = String::new();
    let mut data_lines: Vec<String> = Vec::new();
    let mut read_total = 0usize;
    let mut endpoint_raw: Option<String> = None;

    while endpoint_raw.is_none() {
        let Some(chunk) = stream.next().await else {
            return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
        };
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => return classify_reqwest_error(&e),
        };
        read_total += bytes.len();
        if read_total > MAX_SSE_PREAMBLE_BYTES {
            return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
        }
        buffer.extend_from_slice(&bytes);
        while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                if event_name == "endpoint" && !data_lines.is_empty() {
                    endpoint_raw = Some(data_lines.join("").trim().to_owned());
                    data_lines.clear();
                    event_name.clear();
                    break;
                }
                data_lines.clear();
                event_name.clear();
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("event:") {
                event_name = rest.trim().to_ascii_lowercase();
            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                data_lines.push(rest.trim_start().to_owned());
            }
        }
    }

    let Some(raw_ep) = endpoint_raw.filter(|s| !s.is_empty()) else {
        return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
    };
    let endpoint_url = match url.join(&raw_ep) {
        Ok(u) => u,
        Err(_) => return HandshakeOutcome::failed(ConnectivityReason::InvalidUrl, None),
    };
    if !is_same_origin(&url, &endpoint_url) {
        return HandshakeOutcome::failed(ConnectivityReason::CrossOriginBlocked, None);
    }

    let post_resp = match client
        .post(endpoint_url)
        .header(CONTENT_TYPE, "application/json")
        .header(ACCEPT, "application/json, text/event-stream")
        .json(&initialize_payload())
        .send()
        .await
    {
        Ok(resp) => resp,
        Err(err) => return classify_reqwest_error(&err),
    };
    if let Some(failure) = classify_http_status(post_resp.status()) {
        return failure;
    }

    let post_status = post_resp.status();
    let post_is_sse = post_resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    if post_status == reqwest::StatusCode::ACCEPTED {
        // 经典 SSE 202：无需等待 POST body EOF，直接回落读取原 GET SSE 流。
        drop(post_resp);
    } else if post_is_sse {
        return read_sse_initialize_response(post_resp).await;
    } else {
        match read_response_body_bounded(post_resp, MAX_PAYLOAD_BYTES).await {
            Ok(body) => {
                let text = String::from_utf8_lossy(&body);
                if let Some(res) = parse_initialize_message(&text) {
                    return res;
                }
            }
            Err(reason) => return HandshakeOutcome::failed(reason, None),
        }
    }

    // 经典 SSE 传输：POST 只回 202/确认文本，响应通过原 GET SSE 流异步回传。
    let mut sse_total = 0usize;
    let mut data_bytes = 0usize;
    event_name.clear();
    data_lines.clear();
    while let Some(chunk) = stream.next().await {
        let bytes = match chunk {
            Ok(b) => b,
            Err(e) => return classify_reqwest_error(&e),
        };
        sse_total = sse_total.saturating_add(bytes.len());
        if sse_total > MAX_PAYLOAD_BYTES {
            return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
        }
        buffer.extend_from_slice(&bytes);
        while let Some(pos) = buffer.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = buffer.drain(..=pos).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                if (event_name.is_empty() || event_name == "message") && !data_lines.is_empty() {
                    let payload = data_lines.join("\n");
                    data_lines.clear();
                    data_bytes = 0;
                    event_name.clear();
                    if let Some(res) = parse_initialize_message(&payload) {
                        return res;
                    }
                } else {
                    data_lines.clear();
                    data_bytes = 0;
                    event_name.clear();
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("event:") {
                event_name = rest.trim().to_ascii_lowercase();
            } else if let Some(rest) = trimmed.strip_prefix("data:") {
                let piece = rest.trim_start();
                data_bytes = data_bytes.saturating_add(piece.len());
                if data_bytes > MAX_PAYLOAD_BYTES {
                    return HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None);
                }
                data_lines.push(piece.to_owned());
            }
        }
    }
    HandshakeOutcome::failed(ConnectivityReason::ProtocolError, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post},
        Router,
    };

    #[test]
    fn parses_initialize_response_and_ignores_noise() {
        assert!(parse_initialize_message("booting server...").is_none());
        assert!(parse_initialize_message(r#"{"jsonrpc":"2.0","method":"log"}"#).is_none());
        let ok = parse_initialize_message(
            r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"demo-mcp","version":"1.2.3"}}}"#,
        )
        .expect("initialize ok");
        assert_eq!(ok.status, ConnectivityStatus::Connected);
        assert_eq!(ok.server_name.as_deref(), Some("demo-mcp"));
        assert_eq!(ok.server_version.as_deref(), Some("1.2.3"));

        let err = parse_initialize_message(
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32600,"message":"bad"}}"#,
        )
        .expect("initialize error");
        assert_eq!(err.status, ConnectivityStatus::Failed);
        assert_eq!(err.reason_code, Some(ConnectivityReason::ProtocolError));
    }

    #[test]
    fn rejects_cross_origin_sse_endpoint() {
        let base = Url::parse("http://127.0.0.1:8080/sse").unwrap();
        let same = base.join("/messages?session=1").unwrap();
        let cross = Url::parse("http://evil.example.com:8080/messages").unwrap();
        assert!(is_same_origin(&base, &same));
        assert!(!is_same_origin(&base, &cross));
    }

    #[tokio::test]
    async fn stdio_reports_missing_command() {
        let res = probe_target_with_permit(
            "b1".into(),
            ProbeTarget {
                server_id: "missing".into(),
                server_config: json!({
                    "type": "stdio",
                    "command": "byok-definitely-not-existing-command-xyz-12345"
                }),
            },
            Duration::from_secs(5),
            CancellationToken::new(),
            None,
        )
        .await;
        assert_eq!(res.status, ConnectivityStatus::Failed);
        assert_eq!(res.reason_code, Some(ConnectivityReason::CommandNotFound));
    }

    #[tokio::test]
    async fn http_probe_handles_json_sse_and_auth_statuses() {
        async fn ok_json() -> Response {
            (
                [(CONTENT_TYPE, "application/json")],
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"http-ok","version":"2.0.0"}}}"#,
            )
                .into_response()
        }
        async fn ok_sse() -> Response {
            (
                [(CONTENT_TYPE, "text/event-stream")],
                "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"protocolVersion\":\"2025-03-26\",\"serverInfo\":{\"name\":\"sse-body\"}}}\n\n",
            )
                .into_response()
        }
        async fn unauth() -> StatusCode {
            StatusCode::UNAUTHORIZED
        }
        async fn forbid() -> StatusCode {
            StatusCode::FORBIDDEN
        }

        let app = Router::new()
            .route("/json", post(ok_json))
            .route("/stream", post(ok_sse))
            .route("/401", post(unauth))
            .route("/403", post(forbid));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let r_json = probe_spec(
            json!({ "type": "http", "url": format!("http://{addr}/json") }),
            None,
        )
        .await;
        assert_eq!(r_json.status, ConnectivityStatus::Connected);
        assert_eq!(r_json.server_name.as_deref(), Some("http-ok"));
        assert_eq!(r_json.server_version.as_deref(), Some("2.0.0"));

        let r_sse = probe_spec(
            json!({ "type": "http", "url": format!("http://{addr}/stream") }),
            None,
        )
        .await;
        assert_eq!(r_sse.status, ConnectivityStatus::Connected);
        assert_eq!(r_sse.server_name.as_deref(), Some("sse-body"));

        let r_401 = probe_spec(
            json!({ "type": "http", "url": format!("http://{addr}/401") }),
            None,
        )
        .await;
        assert_eq!(r_401.status, ConnectivityStatus::AuthRequired);
        assert_eq!(r_401.reason_code, Some(ConnectivityReason::Unauthorized));
        assert_eq!(r_401.http_status, Some(401));

        let r_403 = probe_spec(
            json!({ "type": "http", "url": format!("http://{addr}/403") }),
            None,
        )
        .await;
        assert_eq!(r_403.status, ConnectivityStatus::AuthRequired);
        assert_eq!(r_403.reason_code, Some(ConnectivityReason::Forbidden));
        assert_eq!(r_403.http_status, Some(403));

        task.abort();
    }

    #[tokio::test]
    async fn legacy_sse_blocks_cross_origin_and_succeeds_same_origin() {
        async fn cross_sse() -> Response {
            (
                [(CONTENT_TYPE, "text/event-stream")],
                "event: endpoint\ndata: http://evil.invalid/messages\n\n",
            )
                .into_response()
        }
        async fn same_sse() -> Response {
            (
                [(CONTENT_TYPE, "text/event-stream")],
                "event: endpoint\ndata: /messages\n\n",
            )
                .into_response()
        }
        async fn msg_ok() -> Response {
            (
                [(CONTENT_TYPE, "application/json")],
                r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-03-26","serverInfo":{"name":"legacy-sse"}}}"#,
            )
                .into_response()
        }

        let app = Router::new()
            .route("/cross", get(cross_sse))
            .route("/same", get(same_sse))
            .route("/messages", post(msg_ok));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let r_cross = probe_spec(
            json!({ "type": "sse", "url": format!("http://{addr}/cross") }),
            None,
        )
        .await;
        assert_eq!(r_cross.status, ConnectivityStatus::Failed);
        assert_eq!(
            r_cross.reason_code,
            Some(ConnectivityReason::CrossOriginBlocked)
        );

        let r_same = probe_spec(
            json!({ "type": "sse", "url": format!("http://{addr}/same") }),
            None,
        )
        .await;
        assert_eq!(r_same.status, ConnectivityStatus::Connected);
        assert_eq!(r_same.server_name.as_deref(), Some("legacy-sse"));

        task.abort();
    }

    #[tokio::test]
    async fn cancelled_token_returns_cancelled_immediately() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let res = probe_target_with_permit(
            "b2".into(),
            ProbeTarget {
                server_id: "x".into(),
                server_config: json!({ "type": "http", "url": "http://127.0.0.1:1/never" }),
            },
            Duration::from_secs(5),
            cancel,
            None,
        )
        .await;
        assert_eq!(res.status, ConnectivityStatus::Cancelled);
        assert_eq!(res.reason_code, Some(ConnectivityReason::Cancelled));
    }

    #[tokio::test]
    async fn invalid_url_scheme_is_rejected() {
        let res = probe_spec(json!({ "type": "http", "url": "file:///etc/passwd" }), None).await;
        assert_eq!(res.status, ConnectivityStatus::Failed);
        assert_eq!(res.reason_code, Some(ConnectivityReason::InvalidUrl));
    }

    #[test]
    fn target_url_rejects_metadata_link_local_unspecified_and_userinfo() {
        assert_eq!(
            parse_target_url(Some("http://169.254.169.254/latest/meta-data")),
            Err(ConnectivityReason::InvalidUrl)
        );
        assert_eq!(
            parse_target_url(Some("http://[fe80::1]/mcp")),
            Err(ConnectivityReason::InvalidUrl)
        );
        assert_eq!(
            parse_target_url(Some("http://0.0.0.0:8080/mcp")),
            Err(ConnectivityReason::InvalidUrl)
        );
        assert_eq!(
            parse_target_url(Some("http://user:pass@127.0.0.1:8080/mcp")),
            Err(ConnectivityReason::InvalidUrl)
        );
        assert!(parse_target_url(Some("http://127.0.0.1:8080/mcp")).is_ok());

        let base = Url::parse("http://127.0.0.1:8080/sse").unwrap();
        let with_userinfo = Url::parse("http://evil:pw@127.0.0.1:8080/messages").unwrap();
        assert!(!is_same_origin(&base, &with_userinfo));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn stdio_probe_succeeds_with_node_or_skips_when_unavailable() {
        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let script = r#"console.log("noise");process.stdin.setEncoding("utf8");let b="";process.stdin.on("data",d=>{b+=d;const i=b.indexOf("\n");if(i>=0){const m=JSON.parse(b.slice(0,i));if(m.id===1){process.stdout.write(JSON.stringify({jsonrpc:"2.0",id:1,result:{protocolVersion:"2025-03-26",serverInfo:{name:"mock-node",version:"0.1.0"}}})+"\n");setTimeout(()=>process.exit(0),200);}}});"#;
        let res = probe_spec(
            json!({
                "type": "stdio",
                "command": "node",
                "args": ["-e", script]
            }),
            None,
        )
        .await;
        assert_eq!(res.status, ConnectivityStatus::Connected);
        assert_eq!(res.server_name.as_deref(), Some("mock-node"));
        assert_eq!(res.server_version.as_deref(), Some("0.1.0"));
    }
}
