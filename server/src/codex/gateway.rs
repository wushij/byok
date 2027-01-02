//! Codex 独立回环监听与配置生命周期；读状态不写用户文件。
use super::{
    config::{self, ConfigRoute},
    requirements::RequirementsSource,
    CodexSettings, CodexStatus,
};
use crate::{
    model::{CallClient, CallPurpose, CallRoute, NewLlmCall, ProviderType},
    network::NetworkClients,
    provider::{CallRecorder, CancelOnDrop},
    store::Store,
    Error, Result,
};
use axum::{
    body::{to_bytes, Body},
    extract::{Request, State},
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use bytes::Bytes;
use futures_util::StreamExt;
use std::{
    net::SocketAddr,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::Mutex, task::JoinHandle};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct CodexGateway {
    inner: Arc<Inner>,
}
struct Inner {
    store: Store,
    clients: NetworkClients,
    runtime: Mutex<Option<Running>>,
    operations: Mutex<()>,
    last_error: std::sync::Mutex<Option<String>>,
    active: AtomicUsize,
    request_timeout: Duration,
    idle_timeout: Duration,
    /// 网关令牌在库里只生成一次；`store.codex_token()` 每次都要拿全局写锁，而
    /// 校验请求只需要读它，所以取到之后常驻内存。
    token: tokio::sync::OnceCell<String>,
    /// 管理员 requirements 的明确来源；不缓存文件内容，管理员改策略后下一次
    /// inspect/apply 就能看到。测试注入临时文件，生产在装配边界解析系统路径。
    requirements: RequirementsSource,
    /// 官方 ChatGPT Responses 的转发目标；生产固定为官方入口，测试可注入 mock。
    official_base_url: String,
}

/// 客户端正文的体积上限，以及从连接上读完它的时限。
///
/// 读体发生在全局配置锁之外（见 `responses`），所以时限是唯一的兜底：没有它，
/// 一个连上却不发正文的客户端会让这次请求一直挂到连接消失。
const MAX_REQUEST_BODY: usize = 24 * 1024 * 1024;
const MAX_REQUEST_BODY_TIMEOUT: Duration = Duration::from_secs(30);
struct Running {
    port: u16,
    shutdown: CancellationToken,
    alive: Arc<AtomicBool>,
    task: JoinHandle<()>,
}

/// 跨流的活动计数；响应 Body 被客户端丢弃也释放所有权。
pub(super) struct ActiveRequest {
    gateway: CodexGateway,
}
impl Drop for ActiveRequest {
    fn drop(&mut self) {
        self.gateway.inner.active.fetch_sub(1, Ordering::SeqCst);
    }
}

impl CodexGateway {
    pub fn new(store: Store, clients: NetworkClients, requirements: RequirementsSource) -> Self {
        Self::with_timeouts(
            store,
            clients,
            requirements,
            Duration::from_secs(3600),
            Duration::from_secs(1800),
        )
    }

    pub fn with_timeouts(
        store: Store,
        clients: NetworkClients,
        requirements: RequirementsSource,
        request_timeout: Duration,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                store,
                clients,
                runtime: Mutex::new(None),
                operations: Mutex::new(()),
                last_error: std::sync::Mutex::new(None),
                active: AtomicUsize::new(0),
                request_timeout,
                idle_timeout,
                token: tokio::sync::OnceCell::new(),
                requirements,
                official_base_url: super::official::CHATGPT_CODEX_BASE_URL.into(),
            }),
        }
    }

    /// 测试专用：把官方转发目标指向本地 mock，不改变任何生产默认值。
    pub fn with_official_base_url(mut self, base_url: impl Into<String>) -> Self {
        if let Some(inner) = Arc::get_mut(&mut self.inner) {
            inner.official_base_url = base_url.into();
        }
        self
    }

    /// 校验用的网关令牌：第一次从库里取（可能生成），之后直接读缓存。
    async fn token(&self) -> Result<&str> {
        self.inner
            .token
            .get_or_try_init(|| async { self.inner.store.codex_token().await })
            .await
            .map(String::as_str)
    }

    pub fn router(&self) -> Router {
        Router::new()
            .route(
                "/health",
                get(|| async { Json(serde_json::json!({"ok":true,"service":"codex"})) }),
            )
            .route("/v1/responses", post(responses))
            .with_state(self.clone())
    }

    fn record_error(&self, error: Option<String>) {
        *self
            .inner
            .last_error
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = error;
    }

    pub async fn start(&self) -> Result<()> {
        let _operation = self.inner.operations.lock().await;
        let settings = self.inner.store.codex_settings().await?;
        // 旧版本把默认模型的窗口写成全局覆盖；启动时清一次，客户端界面不必等到
        // 下一次模型编辑或重新应用才显示逐模型窗口。
        if let Ok(home) = settings.resolved_home() {
            if config::inspect(&home, &self.inner.requirements).is_ok_and(|status| status.applied) {
                if let Err(error) = config::drop_global_limits(&home) {
                    tracing::warn!(%error, "Codex global context limit cleanup failed");
                }
            }
        }
        self.sync_listener(&settings).await
    }

    async fn sync_listener(&self, settings: &CodexSettings) -> Result<()> {
        let mut runtime = self.inner.runtime.lock().await;
        if settings.enabled
            && runtime
                .as_ref()
                .is_some_and(|r| r.port == settings.port && r.alive.load(Ordering::SeqCst))
        {
            return Ok(());
        }
        // 先绑定新端口，失败时旧监听仍可服务，配置也没有被写入。
        let listener = if settings.enabled {
            match TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], settings.port))).await {
                Ok(listener) => Some(listener),
                Err(error) => {
                    self.record_error(Some(error.to_string()));
                    return Err(error.into());
                }
            }
        } else {
            None
        };
        if let Some(previous) = runtime.take() {
            previous.shutdown.cancel();
            let mut task = previous.task;
            match tokio::time::timeout(Duration::from_secs(10), &mut task).await {
                Ok(_) => {}
                Err(_) => {
                    task.abort();
                    let _ = task.await;
                    tracing::warn!("Codex listener shutdown timed out");
                }
            }
        }
        if let Some(listener) = listener {
            let shutdown = CancellationToken::new();
            let graceful = shutdown.clone();
            let alive = Arc::new(AtomicBool::new(true));
            let serving = alive.clone();
            let router = self.router();
            let task = tokio::spawn(async move {
                if let Err(error) = axum::serve(listener, router)
                    .with_graceful_shutdown(graceful.cancelled_owned())
                    .await
                {
                    tracing::error!(%error, "Codex listener stopped");
                }
                serving.store(false, Ordering::SeqCst);
            });
            *runtime = Some(Running {
                port: settings.port,
                shutdown,
                alive,
                task,
            });
        }
        self.record_error(None);
        Ok(())
    }

    /// 当前正在监听的端口（自己有监听器时才有值）。
    ///
    /// 保存端口时它算"我们自己的监听器"，不能被当成"被别的程序占用"——否则把同一个端口
    /// 再存一次都会报冲突。与 `status()` 判定 `listening` 的口径一致。
    pub async fn listening_port(&self) -> Option<u16> {
        let runtime = self.inner.runtime.lock().await;
        runtime
            .as_ref()
            .filter(|running| running.alive.load(Ordering::SeqCst))
            .map(|running| running.port)
    }

    pub async fn save_settings(&self, settings: CodexSettings) -> Result<CodexSettings> {
        let _operation = self.inner.operations.lock().await;
        settings.validate()?;
        if self.inner.active.load(Ordering::SeqCst) != 0 {
            return Err(Error::Config(
                "Codex has active requests; wait before changing its configuration".into(),
            ));
        }
        let previous = self.inner.store.codex_settings().await?;
        // 接管期间只有可用模型目录可以增减：它不改变客户端已写入的网关路由；
        // 端口、目录、开关和默认模型仍要撤销后重新应用。
        if settings != previous
            && config::inspect(&previous.resolved_home()?, &self.inner.requirements)?.applied
            && !only_model_catalog_changed(&previous, &settings)
        {
            return Err(Error::Config(
                "restore the applied Codex configuration before changing gateway settings".into(),
            ));
        }
        // 校验持久化后尝试运行；启动失败回滚设置，旧监听保持运行。
        let saved = self.inner.store.set_codex_settings(settings).await?;
        if let Err(error) = self.sync_listener(&saved).await {
            self.inner.store.set_codex_settings(previous).await?;
            return Err(error);
        }
        // 每次保存都核对一次已发布目录：第一次刷新失败后 retry 的 model_hashes 已经和
        // 库里相同，只看"这次有没有换列表"会永远跳过重试。未接管时这里会快速 no-op。
        if config::inspect(&saved.resolved_home()?, &self.inner.requirements)?.applied {
            if let Err(error) = self
                .publish_current_catalog(&saved.resolved_home()?, &saved)
                .await
            {
                // 设置已经落库，但显式保存操作不能只报成功：客户端读到的仍是旧目录，
                // 用户会以为新模型已经可用。把两个事实一起返回，并让保存保持可重试。
                return Err(Error::Config(format!(
                    "settings were saved, but the Codex model catalog could not be refreshed: {error}"
                )));
            }
        }
        Ok(saved)
    }

    pub async fn status(&self) -> Result<CodexStatus> {
        self.status_with_restore(Vec::new()).await
    }

    async fn status_with_restore(&self, restore_preserved: Vec<String>) -> Result<CodexStatus> {
        let settings = self.inner.store.codex_settings().await?;
        let home = settings.resolved_home()?;
        let inspected = config::inspect(&home, &self.inner.requirements);
        let (
            configured,
            conflict,
            restorable,
            conflicts,
            managed_conflicts,
            conflict_kind,
            route_owned,
            managed_error,
            managed_scope,
            chatgpt_signed_in,
            config_error,
        ) = match inspected {
            Ok(status) => (
                status.applied,
                status.conflict,
                status.restorable,
                status.conflicts,
                status.managed_conflicts,
                status.conflict_kind,
                status.route_owned,
                status.managed_error,
                status.managed_scope,
                status.chatgpt_signed_in,
                None,
            ),
            Err(error) => (
                false,
                true,
                false,
                Vec::new(),
                Vec::new(),
                "unreadable",
                false,
                None,
                config::MANAGED_SCOPE,
                false,
                Some(error.to_string()),
            ),
        };
        let runtime = self.inner.runtime.lock().await;
        let listening = runtime
            .as_ref()
            .is_some_and(|r| r.port == settings.port && r.alive.load(Ordering::SeqCst));
        let calls: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM llm_calls WHERE client_source = 'codex'")
                .fetch_one(self.inner.store.pool())
                .await?;
        Ok(CodexStatus {
            enabled: settings.enabled,
            listening,
            port: settings.port,
            mode: settings.mode,
            configured,
            config_conflict: conflict,
            restorable,
            conflicts,
            managed_conflicts,
            restore_preserved,
            conflict_kind,
            route_owned,
            managed_error,
            managed_scope,
            chatgpt_signed_in,
            home: home.display().to_string(),
            calls: calls.max(0) as usize,
            last_error: config_error.or_else(|| {
                self.inner
                    .last_error
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone()
            }),
        })
    }

    pub async fn apply(&self) -> Result<CodexStatus> {
        self.apply_with_force(false).await
    }

    pub async fn apply_with_force(&self, force: bool) -> Result<CodexStatus> {
        let _operation = self.inner.operations.lock().await;
        self.apply_locked(force, true).await
    }

    /// 启动后按持久化意图自动恢复 Codex 接管。
    ///
    /// 隔离数据目录下跳过真实用户目录；只在网关已启用、未产生外部/受管冲突且 Codex
    /// 未运行时写回 `config.toml`，绝不强制覆盖配置或结束客户端进程。
    pub async fn reapply_if_desired(&self, shutdown: CancellationToken) {
        if std::env::var_os("BYOK_DATA_DIR").is_some() {
            return;
        }
        self.reapply_if_desired_with(shutdown, super::ui_cache::codex_running)
            .await;
    }

    async fn reapply_if_desired_with(
        &self,
        shutdown: CancellationToken,
        is_running: impl FnOnce() -> bool + Send + 'static,
    ) {
        if shutdown.is_cancelled() {
            return;
        }
        let _operation = self.inner.operations.lock().await;
        if shutdown.is_cancelled() {
            return;
        }
        let desired = match self.inner.store.codex_takeover_desired().await {
            Ok(desired) => desired,
            Err(error) => {
                tracing::warn!(%error, "cannot read Codex takeover intent at startup");
                return;
            }
        };
        if !desired {
            return;
        }
        let settings = match self.inner.store.codex_settings().await {
            Ok(settings) => settings,
            Err(error) => {
                tracing::warn!(%error, "cannot read Codex settings for startup reapply");
                return;
            }
        };
        if !settings.enabled {
            return;
        }
        let home = match settings.resolved_home() {
            Ok(home) => home,
            Err(error) => {
                tracing::warn!(%error, "cannot resolve Codex home for startup reapply");
                return;
            }
        };
        match config::inspect(&home, &self.inner.requirements) {
            Ok(status) if status.applied => return,
            Ok(status) if status.conflict => {
                tracing::warn!(
                    kind = status.conflict_kind,
                    "Codex configuration has conflicts; skipped automatic takeover reapply"
                );
                return;
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(%error, "cannot inspect Codex configuration for startup reapply");
                return;
            }
        }
        let running = tokio::task::spawn_blocking(is_running)
            .await
            .unwrap_or(true);
        if running {
            tracing::info!("Codex is running; skipped automatic takeover reapply");
            return;
        }
        if shutdown.is_cancelled() {
            return;
        }
        match self.apply_locked(false, false).await {
            Ok(_) => tracing::info!("reapplied Codex takeover after startup"),
            Err(error) => {
                tracing::warn!(%error, "failed to reapply Codex takeover after startup");
            }
        }
    }

    async fn apply_locked(&self, force: bool, persist_desired: bool) -> Result<CodexStatus> {
        let settings = self.inner.store.codex_settings().await?;
        if !settings.enabled {
            return Err(Error::Config(
                "enable the Codex gateway before applying configuration".into(),
            ));
        }
        if self.inner.active.load(Ordering::SeqCst) != 0 {
            return Err(Error::Config(
                "Codex has active requests; wait before applying configuration".into(),
            ));
        }
        let home = settings.resolved_home()?;
        let inspected = config::inspect(&home, &self.inner.requirements)?;
        if inspected.conflict {
            let blocking = matches!(
                inspected.conflict_kind,
                "incomplete_update" | "policy_unavailable" | "managed"
            );
            if !force || blocking {
                return Err(Error::Config(
                    match inspected.conflict_kind {
                        "incomplete_update" => {
                            "restore the interrupted Codex configuration update before applying"
                        }
                        "policy_unavailable" => {
                            "Codex requirements could not be read; refusing to apply"
                        }
                        "managed" => "Codex routing is constrained by administrator requirements",
                        "local_drift" => {
                            "Codex configuration still points at this gateway but its catalog or model changed"
                        }
                        _ => "Codex routing conflicts with external configuration",
                    }
                    .into(),
                ));
            }
        }
        self.sync_listener(&settings).await?;
        // 目录正文与自愈发布共用同一份序列化，两边不会漂移。
        let catalog = self.catalog_bytes(&settings).await?;
        let default = settings
            .default_model_hash
            .as_ref()
            .filter(|id| settings.model_hashes.contains(id))
            .ok_or_else(|| Error::Config("select a default Codex model".into()))?;
        let default = self
            .inner
            .store
            .model(default)
            .await?
            .ok_or_else(|| Error::Config(format!("unknown Codex model: {default}")))?;
        // 已接管时目录指针是应用自己维护的：先原地刷新指针和收据，避免把
        // “模型库编辑后目录内容变化”误判成用户改了 Codex 路由而拒绝应用。
        let applied = config::inspect(&home, &self.inner.requirements)?.applied;
        let catalog_path = if applied {
            config::republish_catalog(&home, &catalog)?
        } else {
            config::write_catalog(&home, &catalog)?
        };
        config::apply_with_force(
            &home,
            &ConfigRoute {
                model: default.model_hash.clone(),
                base_url: format!("http://127.0.0.1:{}/v1", settings.port),
                token: self.inner.store.codex_token().await?,
                catalog_path,
                mode: settings.mode,
            },
            &self.inner.requirements,
            force,
        )?;
        if persist_desired {
            self.inner.store.set_codex_takeover_desired(true).await?;
        }
        self.status().await
    }

    /// 本次发布选中的模型 + 每个模型当前的路由指纹；`apply` 与请求路径上的目录
    /// 自愈共用它，保证两边写出的目录是同一份东西。
    async fn catalog_bytes(&self, settings: &CodexSettings) -> Result<Vec<u8>> {
        let mut models = Vec::new();
        for id in &settings.model_hashes {
            models.push(
                self.inner
                    .store
                    .model(id)
                    .await?
                    .ok_or_else(|| Error::Config(format!("unknown Codex model: {id}")))?,
            );
        }
        Ok(serde_json::to_vec_pretty(
            &if settings.mode == super::CodexMode::Hybrid {
                super::catalog::build_hybrid_catalog(&models)?
            } else {
                super::catalog::build_catalog(&models)?
            },
        )?)
    }

    /// 目录是写给客户端的快照，模型被编辑后它会过期。让用户为一次正常编辑付出
    /// 整条链路不可用的代价不对：请求本来就走模型库里的最新配置，这里把目录刷新
    /// 到最新，客户端下一次会话会读到它。
    ///
    /// 比较的是**整份目录**（新组装的 vs 已发布的），不是单个路由指纹：指纹只覆盖路由
    /// 相关字段，改 `display_name` 这类目录可见字段不会让它变化，于是客户端永远显示旧名字。
    ///
    /// 调用方必须持有 `operations` 锁：`config::republish_catalog` 会重写收据，而
    /// `apply` / `restore` / `save_settings` 同样在锁内读写收据——两边并发就会互相覆盖。
    /// 这里不自己取锁（调用方已持有），锁的作用是"每次请求与配置生命周期操作互斥"，
    /// 不是"与无活跃请求前提互斥"。
    ///
    /// 读写都是同步文件 IO，放到阻塞线程池：这条路径每次请求都会走，不能占住
    /// async 工作线程。旧版本全局窗口的清理不在这里——请求路径不做强制修改，
    /// 它留在 `start` / `apply`。
    async fn publish_current_catalog(
        &self,
        home: &std::path::Path,
        settings: &CodexSettings,
    ) -> Result<()> {
        let path = home.to_path_buf();
        let requirements = self.inner.requirements.clone();
        let applied = tokio::task::spawn_blocking({
            let path = path.clone();
            move || config::applied_catalog(&path, &requirements)
        })
        .await
        .map_err(|error| Error::Store(format!("catalog read task failed: {error}")))??;
        let Some(catalog) = applied else {
            return Ok(());
        };
        let fresh: serde_json::Value =
            serde_json::from_slice(&self.catalog_bytes(settings).await?)?;
        if fresh == catalog {
            return Ok(());
        }
        let bytes = serde_json::to_vec_pretty(&fresh)?;
        tokio::task::spawn_blocking(move || config::republish_catalog(&path, &bytes))
            .await
            .map_err(|error| Error::Store(format!("catalog republish task failed: {error}")))??;
        Ok(())
    }

    pub async fn restore(&self) -> Result<CodexStatus> {
        let _operation = self.inner.operations.lock().await;
        if self.inner.active.load(Ordering::SeqCst) != 0 {
            return Err(Error::Config(
                "Codex has active requests; wait before restoring configuration".into(),
            ));
        }
        let settings = self.inner.store.codex_settings().await?;
        let restored = config::restore(&settings.resolved_home()?, &self.inner.requirements)?;
        self.inner.store.set_codex_takeover_desired(false).await?;
        self.status_with_restore(restored.restore_preserved).await
    }

    pub async fn shutdown(&self) -> Result<()> {
        let _operation = self.inner.operations.lock().await;
        let settings = self.inner.store.codex_settings().await?;
        let home = settings.resolved_home()?;
        // 只按"请求出口是否仍属于本机网关"决定收回：目录指针或 model 被客户端改过时
        // 配置仍指向本应用即将停止的端口，应当收回；provider/端点/令牌已被别家接管时
        // 不碰别人的配置。
        let restored = if config::owned_route_active(&home)? {
            config::restore_forced(&home, &self.inner.requirements).map(|_| ())
        } else {
            Ok(())
        };
        let disabled = CodexSettings {
            enabled: false,
            ..settings
        };
        self.sync_listener(&disabled).await?;
        restored
    }
}

fn only_model_catalog_changed(previous: &CodexSettings, next: &CodexSettings) -> bool {
    // 把允许变化的字段还原成旧值后再整体比较：以后给设置加字段时，默认仍会
    // 被挡在接管期间，而不是因为漏列比较条件悄悄放行。
    let mut catalog_only = next.clone();
    catalog_only.model_hashes = previous.model_hashes.clone();
    catalog_only == *previous
}

async fn responses(State(gateway): State<CodexGateway>, request: Request<Body>) -> Response {
    let headers = request.headers().clone();
    let settings_for_auth = match gateway.inner.store.codex_settings().await {
        Ok(settings) => settings,
        Err(error) => return protocol_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let expected = match gateway.token().await {
        Ok(token) => token.to_owned(),
        Err(error) => return protocol_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    let uses_local_header = settings_for_auth.mode == super::CodexMode::Hybrid;
    if uses_local_header {
        let local = headers
            .get(super::official::LOCAL_HEADER)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if local != expected {
            return protocol_error(StatusCode::UNAUTHORIZED, "invalid Codex gateway token");
        }
    } else {
        let authorization = headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .unwrap_or("");
        if authorization != format!("Bearer {expected}") {
            return protocol_error(StatusCode::UNAUTHORIZED, "invalid Codex gateway token");
        }
    }
    // 正文必须在取全局配置锁之前读完：那把锁的持有者是配置生命周期操作
    // （apply / save_settings / restore / shutdown），让一个慢客户端在锁里等正文，
    // 等于让配置操作和退出收回一起等它。读体本身也要有时限，否则一个连上却不发
    // 正文的客户端会把这次请求永久挂住。
    let bytes = match tokio::time::timeout(
        MAX_REQUEST_BODY_TIMEOUT,
        to_bytes(request.into_body(), MAX_REQUEST_BODY),
    )
    .await
    {
        Ok(Ok(bytes)) => bytes,
        Ok(Err(_)) => {
            return protocol_error(StatusCode::PAYLOAD_TOO_LARGE, "Codex request is too large")
        }
        Err(_) => {
            return protocol_error(
                StatusCode::REQUEST_TIMEOUT,
                "Codex request body was not received in time",
            )
        }
    };
    let encoding = headers
        .get(header::CONTENT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    // 入站请求为单一 zstd 编码时保留零拷贝原始字节，供官方透传未改写正文时免重压直发。
    let raw_zstd = encoding
        .as_deref()
        .is_some_and(|value| value.trim().eq_ignore_ascii_case("zstd"))
        .then(|| bytes.clone());
    let bytes = match encoding {
        Some(encoding) if !encoding.trim().is_empty() => {
            match tokio::task::spawn_blocking(move || decode_request_body(&encoding, bytes)).await {
                Ok(Ok(bytes)) => bytes,
                Ok(Err(error)) => {
                    return protocol_error(StatusCode::UNSUPPORTED_MEDIA_TYPE, error.to_string())
                }
                Err(error) => {
                    return protocol_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        format!("failed to decode Codex request body: {error}"),
                    )
                }
            }
        }
        _ => bytes,
    };
    let body: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(body) => body,
        Err(error) => return protocol_error(StatusCode::BAD_REQUEST, error.to_string()),
    };
    let id = body
        .get("model")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let operation = gateway.inner.operations.lock().await;
    let settings = match gateway.inner.store.codex_settings().await {
        Ok(s) => s,
        Err(error) => return protocol_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    if !settings.enabled {
        return protocol_error(StatusCode::SERVICE_UNAVAILABLE, "Codex gateway is disabled");
    }
    let official =
        settings.mode == super::CodexMode::Hybrid && super::catalog::is_official_model(id);
    if !official && !settings.model_hashes.iter().any(|selected| selected == id) {
        return protocol_error(
            StatusCode::BAD_REQUEST,
            "Codex requested a model that is not enabled",
        );
    }
    let model = if official {
        None
    } else {
        match gateway.inner.store.model(id).await {
            Ok(Some(model)) => Some(model),
            Ok(None) => {
                return protocol_error(StatusCode::NOT_FOUND, "Codex model no longer exists")
            }
            Err(error) => {
                return protocol_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string())
            }
        }
    };
    // `home` 解析不出来是环境问题（没有可用的用户主目录），不是"配置冲突"：以前它被折进
    // 下面那条 409 里，用户看到的是"去处理配置冲突"，而真正该做的是显式填一个 home。
    let home = match settings.resolved_home() {
        Ok(home) => home,
        Err(error) => return protocol_error(StatusCode::INTERNAL_SERVER_ERROR, error.to_string()),
    };
    // 目录过期（模型在 apply 之后被编辑）不是错误：把目录刷新成当前配置后继续
    // 服务。刷新失败也只留 warn——请求用的是模型库里的最新配置，目录只影响客户端
    // 下一次会话；让一次旁路自愈失败把整轮请求变成 409 并不划算。
    if let Err(error) = gateway.publish_current_catalog(&home, &settings).await {
        tracing::warn!(
            error = %crate::diagnostics::error_chain(&error),
            "Codex model catalog refresh failed; serving with the model store"
        );
    }
    gateway.inner.active.fetch_add(1, Ordering::SeqCst);
    let active = ActiveRequest {
        gateway: gateway.clone(),
    };
    let cancellation = gateway
        .inner
        .runtime
        .lock()
        .await
        .as_ref()
        .map(|r| r.shutdown.clone())
        .unwrap_or_default();
    drop(operation);
    let thread_id = header_value(
        &headers,
        &[
            "thread-id",
            "x-codex-thread-id",
            "session-id",
            "x-codex-session-id",
        ],
    );
    let subagent = header_value(&headers, &["x-openai-subagent"]);
    if official {
        return forward_official(
            &gateway,
            &home,
            &headers,
            &body,
            bytes,
            raw_zstd,
            id,
            thread_id.as_deref(),
            subagent.as_deref(),
            active,
            cancellation,
        )
        .await;
    }
    let model = model.expect("local model was resolved above");
    drop(raw_zstd);
    super::upstream::respond(
        gateway.inner.store.clone(),
        gateway.inner.clients.clone(),
        super::upstream::RequestContext {
            model,
            source: body,
            timeout: gateway.inner.request_timeout,
            idle: gateway.inner.idle_timeout,
            cancellation,
            thread_id,
            subagent,
        },
        active,
    )
    .await
}

fn header_value(headers: &axum::http::HeaderMap, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        headers
            .get(*name)
            .and_then(|value| value.to_str().ok())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

const MAX_CODEX_DECODED_BYTES: usize = 32 * 1024 * 1024;

/// Codex 混合模式可能按官方客户端的行为发 zstd 请求体。解压后再解析模型 slug；
/// 转发给官方时不再带 `content-encoding`，避免官方后端重复解压。
fn decode_request_body(encoding: &str, bytes: Bytes) -> Result<Bytes> {
    use std::io::Read as _;

    let mut decoded = bytes;
    for item in encoding.split(',').rev() {
        let item = item.trim();
        if item.is_empty() || item.eq_ignore_ascii_case("identity") {
            continue;
        }
        if item.eq_ignore_ascii_case("zstd") {
            let decoder = zstd::stream::Decoder::new(decoded.as_ref())
                .map_err(|error| Error::Protocol(format!("invalid zstd request body: {error}")))?;
            let mut plain = Vec::new();
            decoder
                .take((MAX_CODEX_DECODED_BYTES + 1) as u64)
                .read_to_end(&mut plain)
                .map_err(|error| Error::Protocol(format!("invalid zstd request body: {error}")))?;
            if plain.len() > MAX_CODEX_DECODED_BYTES {
                return Err(Error::Protocol(format!(
                    "decoded Codex request body exceeds {MAX_CODEX_DECODED_BYTES} bytes"
                )));
            }
            decoded = Bytes::from(plain);
        } else {
            return Err(Error::Protocol(format!(
                "unsupported Codex request encoding: {item}"
            )));
        }
    }
    Ok(decoded)
}

#[allow(clippy::too_many_arguments)]
async fn forward_official(
    gateway: &CodexGateway,
    home: &std::path::Path,
    headers: &axum::http::HeaderMap,
    body: &serde_json::Value,
    bytes: Bytes,
    raw_zstd: Option<Bytes>,
    model_id: &str,
    thread_id: Option<&str>,
    subagent: Option<&str>,
    active: ActiveRequest,
    cancellation: CancellationToken,
) -> Response {
    let allow_zstd = super::official::accepts_zstd_request(&gateway.inner.official_base_url);
    forward_official_with_compression(
        gateway,
        home,
        headers,
        body,
        bytes,
        raw_zstd,
        allow_zstd,
        model_id,
        thread_id,
        subagent,
        active,
        cancellation,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn forward_official_with_compression(
    gateway: &CodexGateway,
    home: &std::path::Path,
    headers: &axum::http::HeaderMap,
    body: &serde_json::Value,
    bytes: Bytes,
    raw_zstd: Option<Bytes>,
    allow_zstd: bool,
    model_id: &str,
    thread_id: Option<&str>,
    subagent: Option<&str>,
    active: ActiveRequest,
    cancellation: CancellationToken,
) -> Response {
    let recorder_pair =
        start_official_recorder(gateway, headers, body, model_id, thread_id, subagent).await;
    let client = match gateway
        .inner
        .clients
        .provider_client(gateway.inner.request_timeout)
        .await
    {
        Ok(client) => client,
        Err(error) => {
            record_official_failure(&recorder_pair, &error).await;
            return protocol_error(StatusCode::BAD_GATEWAY, error.to_string());
        }
    };
    let mut official_headers = headers.clone();
    if !official_headers.contains_key(header::AUTHORIZATION) {
        let Some(token) = super::official::chatgpt_access_token(home) else {
            let error = Error::Config("sign in to ChatGPT before using Codex hybrid mode".into());
            record_official_failure(&recorder_pair, &error).await;
            return protocol_error(
                StatusCode::UNAUTHORIZED,
                "sign in to ChatGPT before using Codex hybrid mode",
            );
        };
        let Ok(value) = HeaderValue::from_str(&format!("Bearer {token}")) else {
            let error =
                Error::Config("the stored ChatGPT credential is not a valid bearer token".into());
            record_official_failure(&recorder_pair, &error).await;
            return protocol_error(
                StatusCode::UNAUTHORIZED,
                "the stored ChatGPT credential is not a valid bearer token",
            );
        };
        official_headers.insert(header::AUTHORIZATION, value);
    }
    if !official_headers.contains_key("chatgpt-account-id") {
        if let Some(account_id) = super::official::chatgpt_account_id(home) {
            if let Ok(value) = HeaderValue::from_str(&account_id) {
                official_headers.insert(
                    axum::http::HeaderName::from_static("chatgpt-account-id"),
                    value,
                );
            }
        }
    }
    // 主动剥离混入官方请求中的 BYOK 私有推理回放信封，避免从第三方模型切回官方时
    // 直接触发 HTTP 400 `invalid_encrypted_content`；未命中时零拷贝发送原始 `bytes`。
    let (mut current_body_value, mut current_plain, mut reusable_zstd) =
        match super::official::strip_byok_replay_content(body) {
            Some((sanitized, count)) => match serde_json::to_vec(&sanitized) {
                Ok(encoded) => {
                    tracing::debug!(
                        model = model_id,
                        stripped = count,
                        "stripped BYOK replay envelopes before forwarding to official Codex"
                    );
                    (Some(sanitized), Bytes::from(encoded), None)
                }
                Err(error) => {
                    tracing::warn!(%error, "failed to serialize sanitized official Codex request; sending original bytes");
                    (None, bytes, raw_zstd)
                }
            },
            None => (None, bytes, raw_zstd),
        };
    // 压缩回退与不透明推理纠偏彼此独立计数：压缩被拒最多回退明文 1 次，不挤占 2 次推理纠偏机会。
    let mut plain_fallback_used = false;
    let mut pending_plain_session_mark = false;
    let mut opaque_retries: u8 = 0;
    loop {
        let try_zstd =
            allow_zstd && !plain_fallback_used && !super::official::session_uses_plain(thread_id);
        // 仅首轮消费预压缩缓冲，无论是否走压缩分支都立即释放引用，避免等待响应期间常驻 24 MiB。
        let reusable = reusable_zstd.take();
        let (outbound_bytes, sent_encoding) = if try_zstd {
            match super::official::prepare_zstd_payload(
                &current_plain,
                reusable.as_ref(),
                &cancellation,
            )
            .await
            {
                Some(Some(compressed)) => (compressed, Some("zstd")),
                Some(None) => (current_plain.clone(), None),
                None => {
                    if let Some((recorder, _)) = recorder_pair.as_ref() {
                        let _ = recorder.cancelled().await;
                    }
                    return protocol_error(
                        StatusCode::BAD_GATEWAY,
                        "official Codex request cancelled",
                    );
                }
            }
        } else {
            (current_plain.clone(), None)
        };
        let response = match super::official::forward(
            &client,
            &gateway.inner.official_base_url,
            &official_headers,
            outbound_bytes,
            sent_encoding,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                tracing::warn!(
                    error = %crate::diagnostics::error_chain(&error),
                    opaque_retries,
                    compressed = sent_encoding.is_some(),
                    "official Codex request failed"
                );
                record_official_failure(&recorder_pair, &error).await;
                return protocol_error(StatusCode::BAD_GATEWAY, "official Codex request failed");
            }
        };
        let status = response.status();
        let check_compression = sent_encoding.is_some()
            && !plain_fallback_used
            && matches!(
                status,
                StatusCode::UNSUPPORTED_MEDIA_TYPE | StatusCode::BAD_REQUEST
            );
        let check_opaque =
            opaque_retries < 2 && matches!(status, StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND);
        if !check_compression && !check_opaque {
            if pending_plain_session_mark && status.is_success() {
                super::official::remember_plain_session(thread_id);
            }
            return official_response(response, active, cancellation, recorder_pair).await;
        }
        // 415 无需读取错误体即可直接确认上游拒收 zstd，立即回退明文重发。
        if check_compression && status == StatusCode::UNSUPPORTED_MEDIA_TYPE {
            tracing::info!(
                model = model_id,
                "official Codex rejected zstd request body (HTTP 415); retrying plain"
            );
            drop(response);
            plain_fallback_used = true;
            pending_plain_session_mark = true;
            reusable_zstd = None;
            continue;
        }
        let resp_headers = response.headers().clone();
        let mut stream = response.bytes_stream();
        let mut buffered = Vec::new();
        let mut overflow_chunk: Option<Bytes> = None;
        let mut stream_err = None;
        while let Some(chunk) = tokio::select! {
            _ = cancellation.cancelled() => {
                if let Some((recorder, _)) = recorder_pair.as_ref() {
                    let _ = recorder.cancelled().await;
                }
                return protocol_error(StatusCode::BAD_GATEWAY, "official Codex request cancelled");
            }
            next = stream.next() => next,
        } {
            match chunk {
                Ok(bytes) => {
                    if buffered.len().saturating_add(bytes.len())
                        > super::official::MAX_RECTIFY_ERROR_BYTES
                    {
                        // 超过上限时不再把当前 chunk 并入 buffered，保证缓冲严格有界。
                        overflow_chunk = Some(bytes);
                        break;
                    }
                    buffered.extend_from_slice(&bytes);
                }
                Err(error) => {
                    stream_err = Some(error);
                    break;
                }
            }
        }
        let overflow = overflow_chunk.is_some();
        if !overflow && stream_err.is_none() {
            if check_compression && super::official::is_compression_rejection(status, &buffered) {
                tracing::info!(
                    model = model_id,
                    status = status.as_u16(),
                    "official Codex rejected zstd request body; retrying plain"
                );
                plain_fallback_used = true;
                pending_plain_session_mark = true;
                reusable_zstd = None;
                continue;
            }
            if check_opaque {
                let candidate_body = current_body_value.as_ref().unwrap_or(body);
                if let Some((retry_body, action)) =
                    super::official::retry_body_after_opaque_error(candidate_body, &buffered)
                {
                    if let Ok(encoded) = serde_json::to_vec(&retry_body) {
                        opaque_retries += 1;
                        tracing::info!(
                            model = model_id,
                            opaque_retries,
                            action,
                            "retrying official Codex request after stripping unverifiable reasoning state"
                        );
                        current_body_value = Some(retry_body);
                        current_plain = Bytes::from(encoded);
                        reusable_zstd = None;
                        // 正文已发生纠偏改写，不再把后续成功归因为单纯的压缩回退。
                        pending_plain_session_mark = false;
                        continue;
                    }
                }
            }
        }
        let prefix = Bytes::from(buffered);
        let replay_stream = async_stream::stream! {
            if !prefix.is_empty() {
                yield Ok::<Bytes, reqwest::Error>(prefix);
            }
            if let Some(chunk) = overflow_chunk {
                yield Ok::<Bytes, reqwest::Error>(chunk);
            }
            if let Some(err) = stream_err {
                yield Err(err);
                return;
            }
            if overflow {
                while let Some(next) = stream.next().await {
                    yield next;
                }
            }
        };
        return official_response_from_parts(
            status,
            resp_headers,
            Box::pin(replay_stream),
            active,
            cancellation,
            recorder_pair,
        )
        .await;
    }
}

async fn start_official_recorder(
    gateway: &CodexGateway,
    headers: &axum::http::HeaderMap,
    body: &serde_json::Value,
    model_id: &str,
    thread_id: Option<&str>,
    subagent: Option<&str>,
) -> Option<(CallRecorder, CancelOnDrop)> {
    let call_id = format!("codex-official:{}", uuid::Uuid::new_v4());
    let conversation_id = super::upstream::extract_conversation_id(thread_id, body, &call_id);
    let display_name = super::catalog::official_model_display_name(model_id)
        .unwrap_or(model_id)
        .to_owned();
    let purpose = if super::is_auxiliary_subagent(subagent) {
        CallPurpose::CompactionSummary
    } else {
        CallPurpose::Chat
    };
    let request_url = super::official::target_url(&gateway.inner.official_base_url);
    let recorder = match CallRecorder::start(
        gateway.inner.store.clone(),
        NewLlmCall {
            purpose,
            client_source: CallClient::Codex,
            route: CallRoute::Official,
            call_id: call_id.clone(),
            run_id: call_id,
            conversation_id,
            provider_call_index: 0,
            model_hash: None,
            provider_type: ProviderType::OpenAiResponses,
            provider_url: gateway.inner.official_base_url.clone(),
            request_type: ProviderType::OpenAiResponses,
            request_url,
            model_id: model_id.to_owned(),
            display_name,
            reasoning_effort: {
                let raw = body
                    .pointer("/reasoning/effort")
                    .and_then(serde_json::Value::as_str);
                let is_placeholder = raw.is_none_or(|effort| {
                    matches!(
                        effort.trim().to_ascii_lowercase().as_str(),
                        "" | "none" | "off" | "disabled"
                    )
                });
                if !super::is_auxiliary_subagent(subagent)
                    && is_placeholder
                    && crate::provider::persistent::has_active_codex_persistent_mode(body)
                {
                    Some("persistent".to_owned())
                } else {
                    raw.map(str::to_owned)
                }
            },
            fast: body
                .get("service_tier")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|s| matches!(s, "fast" | "priority")),
            message_count: body
                .get("input")
                .and_then(serde_json::Value::as_array)
                .map_or(1, Vec::len),
            tool_count: body
                .get("tools")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len),
            detailed: false,
        },
    )
    .await
    {
        Ok(recorder) => recorder,
        Err(error) => {
            tracing::warn!(%error, "failed to start recorder for official Codex call");
            return None;
        }
    };
    let guard = recorder.cancel_on_drop();
    let safe_headers = super::official::sanitize_headers(headers);
    if let Err(error) = recorder.request(safe_headers, body).await {
        tracing::warn!(call_id = recorder.call_id(), %error, "failed to record official Codex request payload");
    }
    Some((recorder, guard))
}

async fn record_official_failure(
    recorder_pair: &Option<(CallRecorder, CancelOnDrop)>,
    error: &Error,
) {
    if let Some((recorder, _)) = recorder_pair {
        if let Err(record_error) = recorder.failed(error).await {
            tracing::warn!(call_id = recorder.call_id(), %record_error, "failed to record official Codex failure");
        }
    }
}

/// 官方响应：保留状态码和端到端响应头，正文逐块流回客户端；同时旁路只读观测用量与耗时。
async fn official_response(
    upstream: reqwest::Response,
    active: ActiveRequest,
    cancellation: CancellationToken,
    recorder_pair: Option<(CallRecorder, CancelOnDrop)>,
) -> Response {
    let status = upstream.status();
    let headers = upstream.headers().clone();
    official_response_from_parts(
        status,
        headers,
        Box::pin(upstream.bytes_stream()),
        active,
        cancellation,
        recorder_pair,
    )
    .await
}

async fn official_response_from_parts(
    status: StatusCode,
    headers: axum::http::HeaderMap,
    mut stream: std::pin::Pin<
        Box<dyn futures_util::Stream<Item = std::result::Result<Bytes, reqwest::Error>> + Send>,
    >,
    active: ActiveRequest,
    cancellation: CancellationToken,
    recorder_pair: Option<(CallRecorder, CancelOnDrop)>,
) -> Response {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers.iter() {
        if super::official::should_skip_response_header(name) {
            continue;
        }
        builder = builder.header(name, value);
    }
    let observer = match recorder_pair {
        Some((recorder, guard)) => {
            if let Err(error) = recorder.response_headers(status.as_u16()).await {
                tracing::warn!(call_id = recorder.call_id(), %error, "failed to record official Codex response headers");
            }
            Some((
                super::official::OfficialResponseObserver::new(recorder, status, &headers),
                guard,
            ))
        }
        None => None,
    };
    let body = async_stream::stream! {
        let _active = active;
        let mut observer = observer;
        loop {
            let next = tokio::select! {
                _ = cancellation.cancelled() => {
                    if let Some((obs, _)) = observer.as_mut() {
                        obs.on_cancelled().await;
                    }
                    break;
                }
                next = stream.next() => next,
            };
            match next {
                Some(Ok(bytes)) => {
                    if let Some((obs, _)) = observer.as_mut() {
                        obs.on_chunk(&bytes).await;
                    }
                    yield Ok::<Bytes, std::io::Error>(bytes);
                }
                Some(Err(error)) => {
                    tracing::warn!(%error, "official Codex response stream ended with an error");
                    if let Some((obs, _)) = observer.as_mut() {
                        obs.on_stream_error(&error).await;
                    }
                    yield Err(std::io::Error::other(error.to_string()));
                    break;
                }
                None => {
                    if let Some((obs, _)) = observer.as_mut() {
                        obs.on_eof().await;
                    }
                    break;
                }
            }
        }
    };
    match builder.body(Body::from_stream(body)) {
        Ok(response) => response,
        Err(error) => protocol_error(
            StatusCode::BAD_GATEWAY,
            format!("official Codex response could not be relayed: {error}"),
        ),
    }
}

pub(super) fn protocol_error(status: StatusCode, message: impl Into<String>) -> Response {
    (
        status,
        Json(
            serde_json::json!({"error":{"type":"invalid_request_error","message":message.into()}}),
        ),
    )
        .into_response()
}

/// 对话失败的外壳：协议结构不变，message 换成稳定码 + 安全摘要 + 定位编号。
///
/// `codex/upstream.rs` 在拿到调用编号后调用它；没有编号的前置失败传 `None`，
/// 文案里会明确标 unknown，不伪造编号。
pub(super) fn protocol_failure(
    status: StatusCode,
    error: &Error,
    reference: Option<&str>,
) -> Response {
    protocol_failure_with_meta(status, error, reference, None, None, None)
}

pub(super) fn protocol_failure_with_meta(
    status: StatusCode,
    error: &Error,
    reference: Option<&str>,
    error_code: Option<&str>,
    error_type: Option<&str>,
    retry_after: Option<u64>,
) -> Response {
    let message = match reference {
        Some(reference) => error.public_message_with_reference(reference),
        None => error.public_message(),
    };
    tracing::warn!(
        code = error.code(),
        status = ?error.upstream_status(),
        detail = %error.diagnostic_message(),
        "Codex request failed; the client receives the stable code and summary only"
    );
    let kind = error_type
        .filter(|value| is_safe_error_token(value))
        .unwrap_or("invalid_request_error");
    let mut err = serde_json::json!({"type": kind, "message": message});
    if let Some(code) = error_code.filter(|value| is_safe_error_token(value)) {
        err["code"] = serde_json::json!(code);
    }
    let mut response = (status, Json(serde_json::json!({"error": err}))).into_response();
    if let Some(seconds) = retry_after.filter(|seconds| (1..=3600).contains(seconds)) {
        if let Ok(value) = HeaderValue::from_str(&seconds.to_string()) {
            response.headers_mut().insert(header::RETRY_AFTER, value);
        }
    }
    response
}

fn is_safe_error_token(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelConfigInput, ModelType};
    use crate::store::{ProxyMode, ProxySettingsInput};
    use std::pin::Pin;
    use std::task::{Context, Poll};

    /// 一个只连上、不发正文的客户端：第一次被读时通知测试，然后永远 Pending，
    /// 也不注册唤醒——正是"连接还在，正文不再前进"的形态。
    struct StalledBody {
        started: Option<tokio::sync::oneshot::Sender<()>>,
    }

    impl futures_util::Stream for StalledBody {
        type Item = std::result::Result<axum::body::Bytes, std::io::Error>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            Poll::Pending
        }
    }

    async fn enabled_gateway() -> (tempfile::TempDir, Store, CodexGateway, String) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::connect(&format!(
            "sqlite://{}",
            directory.path().join("test.db").display()
        ))
        .await
        .unwrap();
        // 本组网络回归固定直连，避免读取真实 Windows 系统代理。
        store
            .set_proxy_settings(ProxySettingsInput {
                mode: ProxyMode::Direct,
                address: String::new(),
                auth_enabled: false,
                username: String::new(),
                password: None,
            })
            .await
            .unwrap();
        let model = store
            .create_model(&ModelConfigInput {
                sort_order: 0,
                display_name: "Codex lock test model".into(),
                group_name: None,
                model_type: ModelType::OpenAi,
                model_family: Default::default(),
                base_url: "http://127.0.0.1:1".into(),
                use_full_url: true,
                api_key: "vendor-secret".into(),
                tooltip_data: "Codex lock test".into(),
                model_id: "vendor-model".into(),
                reasoning_effort: None,
                openai_endpoint: "/v1/responses".into(),
                openai_extra_params_enabled: false,
                openai_extra_params: serde_json::json!({}),
                custom_headers_enabled: false,
                custom_headers: serde_json::json!({}),
                anthropic_extra_params_enabled: false,
                anthropic_extra_params: serde_json::json!({}),
                context_window_tokens: Some(32_768),
                max_completion_tokens: Some(4_096),
                anthropic_max_tokens: None,
                anthropic_thinking_effort: None,
                thinking_budget_tokens: None,
            })
            .await
            .unwrap();
        let port = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        store
            .set_codex_settings(CodexSettings {
                enabled: true,
                port,
                home: directory.path().join("codex-home").display().to_string(),
                model_hashes: vec![model.model_hash.clone()],
                default_model_hash: Some(model.model_hash.clone()),
                mode: Default::default(),
            })
            .await
            .unwrap();
        let token = store.codex_token().await.unwrap();
        let gateway = CodexGateway::new(
            store.clone(),
            NetworkClients::new(store.clone()),
            RequirementsSource::unmanaged(),
        );
        (directory, store, gateway, token)
    }

    /// 准入段读客户端正文时不能握着全局配置锁：慢客户端卡住的是它自己的连接，不能
    /// 连带卡住配置操作与退出收回（`shutdown` 抢的就是同一把锁）。
    #[tokio::test]
    async fn a_stalled_request_body_does_not_hold_the_configuration_lock() {
        let (_directory, _store, gateway, token) = enabled_gateway().await;
        let (started, reading) = tokio::sync::oneshot::channel();
        let request = Request::post("/v1/responses")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .body(Body::from_stream(StalledBody {
                started: Some(started),
            }))
            .unwrap();
        let router = gateway.router();
        let stalled = tokio::spawn(async move {
            use tower::ServiceExt;
            router.oneshot(request).await
        });
        // 读到正文了才说明请求已经进入准入段：此刻配置操作必须还能拿到锁。
        reading.await.unwrap();

        tokio::time::timeout(Duration::from_secs(5), gateway.start())
            .await
            .expect("配置操作被一个读不完正文的客户端挡在锁外")
            .unwrap();

        stalled.abort();
    }

    /// 只改模型显示名（slug 是 `model_hash`，改名不动它）也必须刷新已发布的目录，
    /// 否则 Codex 的模型列表里永远是旧名字。路由指纹只覆盖路由字段，看它会漏掉这次编辑，
    /// 所以要比较整份目录。
    #[tokio::test]
    async fn renaming_a_model_republishes_the_catalog() {
        let (directory, store, gateway, _token) = enabled_gateway().await;
        let mut settings = store.codex_settings().await.unwrap();
        settings.home = directory.path().join("home").display().to_string();
        std::fs::create_dir_all(&settings.home).unwrap();
        store.set_codex_settings(settings.clone()).await.unwrap();
        gateway.apply_with_force(false).await.unwrap();
        let home = std::path::PathBuf::from(&settings.home);
        let before = config::applied_catalog(&home, &RequirementsSource::unmanaged())
            .unwrap()
            .unwrap();

        let model = store
            .model(&settings.model_hashes[0])
            .await
            .unwrap()
            .unwrap();
        let renamed = store
            .update_model(
                &model.model_hash,
                &model.config_input("Renamed Model".into(), model.sort_order),
            )
            .await
            .unwrap();
        assert_eq!(renamed.model_hash, model.model_hash, "改名不动 slug");

        gateway
            .publish_current_catalog(&home, &settings)
            .await
            .unwrap();

        let after = config::applied_catalog(&home, &RequirementsSource::unmanaged())
            .unwrap()
            .unwrap();
        assert_eq!(
            after["models"][0]["display_name"], "Renamed Model",
            "改名后目录没刷新"
        );
        assert_ne!(
            after["models"][0]["display_name"],
            before["models"][0]["display_name"]
        );
    }

    /// 界面模式由 Codex 自己管理，网关启动不能改写或回滚它。
    #[tokio::test]
    async fn start_preserves_the_client_display_mode() {
        let (directory, store, gateway, _token) = enabled_gateway().await;
        let mut settings = store.codex_settings().await.unwrap();
        settings.home = directory.path().join("home").display().to_string();
        std::fs::create_dir_all(&settings.home).unwrap();
        store.set_codex_settings(settings.clone()).await.unwrap();
        let config_path = std::path::Path::new(&settings.home).join("config.toml");
        std::fs::write(
            &config_path,
            "[desktop]\nconversationDetailMode = \"STEPS_COMMANDS\"\n",
        )
        .unwrap();
        gateway.apply_with_force(false).await.unwrap();
        // 旧版本留下的 marker 也不能触发任何界面模式回滚。
        std::fs::write(
            std::path::Path::new(&settings.home).join(".byok-client-mode.json"),
            r#"{"active":true,"original":"STEPS_PROSE","remembered_prose":false}"#,
        )
        .unwrap();

        gateway.start().await.unwrap();

        let after = std::fs::read_to_string(config_path).unwrap();
        assert!(
            after.contains("conversationDetailMode = \"STEPS_COMMANDS\""),
            "gateway start changed the client display mode: {after}"
        );
    }

    /// 网关令牌在库里只生成一次：`store.codex_token()` 每次都要拿全局写锁，而校验只需要
    /// 读它，所以第一次取到之后常驻内存（`token()` 里那枚 `OnceCell`）。
    #[tokio::test]
    async fn the_gateway_token_is_read_from_the_store_once() {
        let (_directory, _store, gateway, token) = enabled_gateway().await;
        assert!(gateway.inner.token.get().is_none(), "还没用过就不该有缓存");

        assert_eq!(gateway.token().await.unwrap(), token);
        assert_eq!(
            gateway.inner.token.get().map(String::as_str),
            Some(token.as_str())
        );
        assert_eq!(gateway.token().await.unwrap(), token);
    }

    /// 对话失败只换协议外壳里的 message：稳定码 + 安全摘要 + 调用编号，上游正文不出现。
    #[tokio::test]
    async fn protocol_failures_report_a_stable_code_and_reference() {
        let error = Error::UpstreamRejected {
            label: "upstream HTTP".into(),
            status: 502,
            body: "gateway said no sk-codex-secret".into(),
            retry_after_secs: None,
        };
        let response = protocol_failure(StatusCode::BAD_GATEWAY, &error, Some("codex:call-1"));
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let message = value["error"]["message"].as_str().unwrap();
        assert!(message.contains("BYOK-UPSTREAM_HTTP"), "{message}");
        assert!(message.contains("codex:call-1"), "{message}");
        assert!(!message.contains("sk-codex-secret"), "{message}");
        assert!(!message.contains("gateway said no"), "{message}");
        assert_eq!(value["error"]["type"], "invalid_request_error");
    }

    #[tokio::test]
    async fn protocol_failure_with_meta_preserves_safe_codes_and_retry_after() {
        let error = Error::UpstreamRejected {
            label: "upstream HTTP".into(),
            status: 429,
            body: "raw upstream prose".into(),
            retry_after_secs: None,
        };
        let response = protocol_failure_with_meta(
            StatusCode::TOO_MANY_REQUESTS,
            &error,
            Some("codex:call-2"),
            Some("rate_limit_exceeded"),
            Some("rate_limit_error"),
            Some(12),
        );
        assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            response
                .headers()
                .get(header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("12")
        );
        let body = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(value["error"]["code"], "rate_limit_exceeded");
        assert_eq!(value["error"]["type"], "rate_limit_error");
        let message = value["error"]["message"].as_str().unwrap();
        assert!(!message.contains("raw upstream prose"), "{message}");

        // 含空格或特殊字符的不安全枚举值必须被过滤。
        let unsafe_response = protocol_failure_with_meta(
            StatusCode::BAD_REQUEST,
            &error,
            None,
            Some("bad code with spaces"),
            Some("bad-type!"),
            Some(9999),
        );
        assert!(unsafe_response.headers().get(header::RETRY_AFTER).is_none());
        let body = to_bytes(unsafe_response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let value: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(value["error"].get("code").is_none());
        assert_eq!(value["error"]["type"], "invalid_request_error");
    }

    #[tokio::test]
    async fn reapply_restores_codex_after_shutdown_but_respects_restore() {
        let (_directory, store, gateway, _token) = enabled_gateway().await;
        assert!(!store.codex_takeover_desired().await.unwrap());

        let applied = gateway.apply().await.unwrap();
        assert!(applied.configured);
        assert!(store.codex_takeover_desired().await.unwrap());

        gateway.shutdown().await.unwrap();
        let after_shutdown = gateway.status().await.unwrap();
        assert!(!after_shutdown.configured);
        assert!(store.codex_takeover_desired().await.unwrap());

        gateway.start().await.unwrap();
        gateway
            .reapply_if_desired_with(CancellationToken::new(), || false)
            .await;
        assert!(gateway.status().await.unwrap().configured);

        let restored = gateway.restore().await.unwrap();
        assert!(!restored.configured);
        assert!(!store.codex_takeover_desired().await.unwrap());

        gateway
            .reapply_if_desired_with(CancellationToken::new(), || false)
            .await;
        assert!(!gateway.status().await.unwrap().configured);
        gateway.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn reapply_skips_when_codex_running_conflicting_or_cancelled() {
        let (directory, store, gateway, _token) = enabled_gateway().await;
        gateway.apply().await.unwrap();
        gateway.shutdown().await.unwrap();
        gateway.start().await.unwrap();

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        gateway.reapply_if_desired_with(cancelled, || false).await;
        assert!(!gateway.status().await.unwrap().configured);

        gateway
            .reapply_if_desired_with(CancellationToken::new(), || true)
            .await;
        assert!(!gateway.status().await.unwrap().configured);

        let config_path = directory.path().join("codex-home").join("config.toml");
        let external = "model_provider = \"external\"\n\n[model_providers.external]\nbase_url = \"https://example.invalid/v1\"\n";
        std::fs::write(&config_path, external).unwrap();
        gateway
            .reapply_if_desired_with(CancellationToken::new(), || false)
            .await;
        assert_eq!(std::fs::read_to_string(&config_path).unwrap(), external);
        assert!(!gateway.status().await.unwrap().configured);
        assert!(store.codex_takeover_desired().await.unwrap());

        std::fs::remove_file(&config_path).unwrap();
        gateway
            .reapply_if_desired_with(CancellationToken::new(), || false)
            .await;
        assert!(gateway.status().await.unwrap().configured);
        gateway.shutdown().await.unwrap();
    }

    #[tokio::test]
    async fn official_forward_strips_byok_replay_and_retries_opaque_400() {
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
        let captured_mock = captured.clone();
        let mock_app = Router::new().route(
            "/responses",
            post(move |Json(payload): Json<serde_json::Value>| {
                let captured_mock = captured_mock.clone();
                async move {
                    let count = {
                        let mut guard = captured_mock.lock().unwrap();
                        guard.push(payload);
                        guard.len()
                    };
                    if count == 1 {
                        (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({
                                "error": {
                                    "code": "invalid_encrypted_content",
                                    "message": "The encrypted content for item rs_foreign could not be verified."
                                }
                            })),
                        )
                            .into_response()
                    } else if count == 2 {
                        (
                            StatusCode::NOT_FOUND,
                            Json(serde_json::json!({
                                "error": {
                                    "code": "not_found",
                                    "message": "Item with id 'rs_dfc8e95e58ab48438517afbdb006a62f' not found. Items are not persisted when `store` is set to false."
                                }
                            })),
                        )
                            .into_response()
                    } else {
                        (
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            "event: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"status\":\"completed\",\"output\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":2,\"total_tokens\":12}}}\n\n",
                        )
                            .into_response()
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_task = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let (_directory, store, gateway, token) = enabled_gateway().await;
        let mut settings = store.codex_settings().await.unwrap();
        settings.mode = crate::codex::CodexMode::Hybrid;
        store.set_codex_settings(settings).await.unwrap();
        let gateway = gateway.with_official_base_url(format!("http://{addr}"));
        let byok_cipher = format!(
            "{}eyJvd25lciI6ImFiYyJ9",
            crate::codex::bridge::REPLAY_PREFIX
        );
        let req_body = serde_json::json!({
            "model": "gpt-6-luna",
            "stream": true,
            "input": [
                {"type": "message", "role": "user", "content": "问题一"},
                {
                    "type": "reasoning",
                    "id": "rs_byok_summary",
                    "summary": [{"type": "summary_text", "text": "可见思考摘要"}],
                    "content": null,
                    "encrypted_content": byok_cipher
                },
                {
                    "type": "reasoning",
                    "id": "rs_foreign",
                    "summary": [],
                    "encrypted_content": "gAAAAAB-foreign"
                },
                {"type": "message", "role": "assistant", "content": "回答一"},
                {"type": "message", "role": "user", "content": "问题二"}
            ]
        });

        let request = Request::post("/v1/responses")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(crate::codex::official::LOCAL_HEADER, token.as_str())
            .body(Body::from(serde_json::to_vec(&req_body).unwrap()))
            .unwrap();
        let response = {
            use tower::ServiceExt;
            gateway.router().oneshot(request).await.unwrap()
        };
        assert_eq!(response.status(), StatusCode::OK);
        let body_bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        assert!(std::str::from_utf8(&body_bytes)
            .unwrap()
            .contains("response.completed"));

        {
            let seen = captured.lock().unwrap();
            assert_eq!(seen.len(), 3);
            // 第 1 次：主动剥离 BYOK 信封与第三方 id（保留 summary 与官方密文）。
            let first_items = seen[0]["input"].as_array().unwrap();
            assert_eq!(first_items.len(), 5);
            assert!(first_items[1].get("id").is_none());
            assert!(first_items[1].get("encrypted_content").is_none());
            assert_eq!(first_items[1]["summary"][0]["text"], "可见思考摘要");
            assert_eq!(first_items[2]["encrypted_content"], "gAAAAAB-foreign");
            // 第 2 次：剥离残余异源官方密文（空壳移除，带 summary 的保留）。
            let second_items = seen[1]["input"].as_array().unwrap();
            assert_eq!(second_items.len(), 4);
            assert!(second_items[1].get("encrypted_content").is_none());
            // 第 3 次：移除无密文 reasoning 项，所有 user / assistant 消息 100% 保留。
            let third_items = seen[2]["input"].as_array().unwrap();
            assert_eq!(third_items.len(), 3);
            assert_eq!(third_items[0]["content"], "问题一");
            assert_eq!(third_items[1]["content"], "回答一");
            assert_eq!(third_items[2]["content"], "问题二");
        }

        let calls = store.llm_calls(10).await.unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].status, "completed");
        assert_eq!(calls[0].total_tokens, Some(12));
        mock_task.abort();
    }

    #[tokio::test]
    async fn official_forward_does_not_retry_unrelated_400() {
        let attempts = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let attempts_mock = attempts.clone();
        let mock_app = Router::new().route(
            "/responses",
            post(move || {
                let attempts_mock = attempts_mock.clone();
                async move {
                    attempts_mock.fetch_add(1, Ordering::SeqCst);
                    (
                        StatusCode::BAD_REQUEST,
                        Json(serde_json::json!({
                            "error": { "code": "invalid_request_error", "message": "unsupported parameter" }
                        })),
                    )
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_task = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let (_directory, store, gateway, token) = enabled_gateway().await;
        let mut settings = store.codex_settings().await.unwrap();
        settings.mode = crate::codex::CodexMode::Hybrid;
        store.set_codex_settings(settings).await.unwrap();
        let gateway = gateway.with_official_base_url(format!("http://{addr}"));
        let request = Request::post("/v1/responses")
            .header(header::AUTHORIZATION, format!("Bearer {token}"))
            .header(header::CONTENT_TYPE, "application/json")
            .header(crate::codex::official::LOCAL_HEADER, token.as_str())
            .body(Body::from(
                serde_json::to_vec(&serde_json::json!({
                    "model": "gpt-6-luna",
                    "input": [{"type": "message", "role": "user", "content": "hi"}]
                }))
                .unwrap(),
            ))
            .unwrap();
        let response = {
            use tower::ServiceExt;
            gateway.router().oneshot(request).await.unwrap()
        };
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body_bytes = to_bytes(response.into_body(), 64 * 1024).await.unwrap();
        assert!(std::str::from_utf8(&body_bytes)
            .unwrap()
            .contains("unsupported parameter"));
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
        mock_task.abort();
    }

    /// 端到端验证官方转发 zstd 路径：
    /// 1. 首次入站单一 zstd 且未改写时直透原始字节；
    /// 2. 上游以 `400 {"detail":"Bad Request"}` 拒绝后独立回退明文，不消耗 2 次推理纠偏预算；
    /// 3. 回退明文 2xx 成功后记住真实 `thread_id`，同会话后续请求直接发明文；缺失 `thread_id` 不记忆。
    #[tokio::test]
    async fn official_forward_reuses_zstd_falls_back_independently_and_remembers_thread() {
        type Seen = std::sync::Arc<std::sync::Mutex<Vec<(Option<String>, Bytes, String)>>>;
        let captured: Seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let captured_mock = captured.clone();
        let mock_app = Router::new().route(
            "/responses",
            post(move |headers: axum::http::HeaderMap, body: Bytes| {
                let captured_mock = captured_mock.clone();
                async move {
                    let enc = headers
                        .get(header::CONTENT_ENCODING)
                        .and_then(|v| v.to_str().ok())
                        .map(str::to_owned);
                    let attempt_idx = {
                        let mut seen = captured_mock.lock().unwrap();
                        let idx = seen.len();
                        let marker = headers
                            .get("x-test-case")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or("")
                            .to_owned();
                        seen.push((enc.clone(), body, marker));
                        idx
                    };
                    match attempt_idx {
                        // 用例 1 第 1 次：拒收 zstd
                        0 => (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({ "detail": "Bad Request" })),
                        )
                            .into_response(),
                        // 用例 1 第 2 次（已回退明文）：触发第 1 次推理纠偏
                        1 => (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({
                                "error": {
                                    "code": "invalid_encrypted_content",
                                    "message": "The encrypted content for item rs_foreign could not be verified."
                                }
                            })),
                        )
                            .into_response(),
                        // 用例 1 第 3 次（仍明文）：触发第 2 次推理纠偏（验证压缩回退未挤占 2 次额度）
                        2 => (
                            StatusCode::BAD_REQUEST,
                            Json(serde_json::json!({
                                "error": {
                                    "code": "invalid_encrypted_content",
                                    "message": "Item with id 'rs_foreign' not found."
                                }
                            })),
                        )
                            .into_response(),
                        // 用例 2 第 1 次（全新 thread_id）：拒收 zstd
                        4 => (
                            StatusCode::UNSUPPORTED_MEDIA_TYPE,
                            Json(serde_json::json!({ "detail": "unsupported" })),
                        )
                            .into_response(),
                        // 其余均成功返回最小 SSE
                        _ => (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "text/event-stream")],
                            "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_ok\",\"status\":\"completed\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1,\"total_tokens\":2}}}\n\ndata: [DONE]\n\n",
                        )
                            .into_response(),
                    }
                }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mock_task = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let (_directory, store, gateway, _token) = enabled_gateway().await;
        let gateway = gateway.with_official_base_url(format!("http://{addr}"));
        let home = std::env::temp_dir();
        let req_body = serde_json::json!({
            "model": "gpt-6-luna",
            "input": [
                {
                    "type": "reasoning",
                    "id": "rs_foreign",
                    "summary": [{"type": "summary_text", "text": "s"}],
                    "encrypted_content": "gAAAAAB-foreign"
                },
                {
                    "type": "message",
                    "role": "user",
                    "content": "a".repeat(80 * 1024)
                }
            ]
        });
        let plain_bytes = Bytes::from(serde_json::to_vec(&req_body).unwrap());
        let raw_zstd = Bytes::from(
            zstd::stream::encode_all(std::io::Cursor::new(plain_bytes.as_ref()), 3).unwrap(),
        );
        let make_headers = |case: &str| {
            let mut headers = axum::http::HeaderMap::new();
            headers.insert(header::AUTHORIZATION, "Bearer test".parse().unwrap());
            headers.insert(header::CONTENT_TYPE, "application/json".parse().unwrap());
            headers.insert("x-test-case", case.parse().unwrap());
            headers
        };

        // 用例 1：验证压缩回退与 2 次推理纠偏预算完全独立。
        let active1 = {
            gateway.inner.active.fetch_add(1, Ordering::SeqCst);
            ActiveRequest {
                gateway: gateway.clone(),
            }
        };
        let resp1 = forward_official_with_compression(
            &gateway,
            &home,
            &make_headers("budget-isolation"),
            &req_body,
            plain_bytes.clone(),
            Some(raw_zstd.clone()),
            true,
            "gpt-6-luna",
            Some("thread-isolation"),
            None,
            active1,
            CancellationToken::new(),
        )
        .await;
        assert_eq!(resp1.status(), StatusCode::OK);
        let _ = to_bytes(resp1.into_body(), 64 * 1024).await.unwrap();

        // 用例 2：无推理纠偏的压缩 415 回退成功后记住真实 thread_id，后续直接发明文。
        let remembered_thread = format!("thread-remember-{}", uuid::Uuid::new_v4());
        let plain_only_body = serde_json::json!({
            "model": "gpt-6-luna",
            "input": [{"type": "message", "role": "user", "content": "x".repeat(80 * 1024)}]
        });
        let plain_only_bytes = Bytes::from(serde_json::to_vec(&plain_only_body).unwrap());
        let plain_only_zstd = Bytes::from(
            zstd::stream::encode_all(std::io::Cursor::new(plain_only_bytes.as_ref()), 3).unwrap(),
        );
        for case in ["remember-first", "remember-second"] {
            let active = {
                gateway.inner.active.fetch_add(1, Ordering::SeqCst);
                ActiveRequest {
                    gateway: gateway.clone(),
                }
            };
            let resp = forward_official_with_compression(
                &gateway,
                &home,
                &make_headers(case),
                &plain_only_body,
                plain_only_bytes.clone(),
                Some(plain_only_zstd.clone()),
                true,
                "gpt-6-luna",
                Some(&remembered_thread),
                None,
                active,
                CancellationToken::new(),
            )
            .await;
            assert_eq!(resp.status(), StatusCode::OK);
            let _ = to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        }

        // 用例 3：验证直透字节未经过重新压缩，且各阶段编码完全符合预期。
        let seen = captured.lock().unwrap();
        assert_eq!(seen.len(), 7);
        assert_eq!(seen[0].0.as_deref(), Some("zstd"));
        assert_eq!(seen[0].1, raw_zstd);
        assert_eq!(seen[1].0, None);
        assert_eq!(seen[2].0, None);
        assert_eq!(seen[3].0, None);
        assert_eq!(seen[4].0.as_deref(), Some("zstd"));
        assert_eq!(seen[4].1, plain_only_zstd);
        assert_eq!(seen[5].0, None);
        assert_eq!(seen[6].0, None);
        assert!(crate::codex::official::session_uses_plain(Some(
            &remembered_thread
        )));
        assert!(!crate::codex::official::session_uses_plain(Some(
            "thread-isolation"
        )));
        drop(seen);
        drop(store);
        mock_task.abort();
    }
}
