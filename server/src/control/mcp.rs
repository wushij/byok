//! MCP 管理面 HTTP 路由：清单、增删改、工具矩阵开关、批量切换、本机发现导入与忽略。

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::sse::{KeepAlive, KeepAliveStream, Sse},
    Json,
};
use serde::Deserialize;

use crate::{
    mcp::{
        connectivity::{
            self, BatchSseStream, CheckMcpRequest, CheckMcpSpecRequest, ConnectivityResult,
        },
        BulkToggleMcpResult, DiscoveredMcpItem, ImportMcpResult, McpOverview, McpServerView,
        ToggleMcpResult, UpsertMcpInput,
    },
    Result,
};

use super::ControlService;

#[derive(Debug, Deserialize)]
pub struct DiscoverQuery {
    #[serde(default)]
    pub include_ignored: bool,
}

#[derive(Debug, Deserialize)]
pub struct DeleteQuery {
    #[serde(default = "default_true")]
    pub remove_from_apps: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct ToggleAppInput {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct BulkToggleInput {
    pub app_id: String,
    pub server_ids: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct ImportInput {
    pub ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct IgnoreInput {
    pub ids: Vec<String>,
}

pub async fn overview(State(service): State<ControlService>) -> Result<Json<McpOverview>> {
    Ok(Json(service.mcp().overview().await?))
}

pub async fn upsert(
    State(service): State<ControlService>,
    Json(input): Json<UpsertMcpInput>,
) -> Result<Json<McpServerView>> {
    Ok(Json(service.mcp().upsert(input).await?))
}

pub async fn remove(
    State(service): State<ControlService>,
    Path(id): Path<String>,
    Query(query): Query<DeleteQuery>,
) -> Result<StatusCode> {
    service.mcp().remove(&id, query.remove_from_apps).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn toggle_app(
    State(service): State<ControlService>,
    Path((id, app_id)): Path<(String, String)>,
    Json(input): Json<ToggleAppInput>,
) -> Result<Json<ToggleMcpResult>> {
    Ok(Json(
        service
            .mcp()
            .set_app_enabled(&id, &app_id, input.enabled)
            .await?,
    ))
}

pub async fn bulk_toggle(
    State(service): State<ControlService>,
    Json(input): Json<BulkToggleInput>,
) -> Result<Json<BulkToggleMcpResult>> {
    Ok(Json(
        service
            .mcp()
            .bulk_set_app(&input.app_id, &input.server_ids, input.enabled)
            .await?,
    ))
}

pub async fn discover(
    State(service): State<ControlService>,
    Query(query): Query<DiscoverQuery>,
) -> Result<Json<Vec<DiscoveredMcpItem>>> {
    Ok(Json(service.mcp().discover(query.include_ignored).await?))
}

pub async fn import_discovered(
    State(service): State<ControlService>,
    Json(input): Json<ImportInput>,
) -> Result<Json<ImportMcpResult>> {
    Ok(Json(service.mcp().import_discovered(&input.ids).await?))
}

pub async fn ignore_discovered(
    State(service): State<ControlService>,
    Json(input): Json<IgnoreInput>,
) -> Result<StatusCode> {
    service.mcp().ignore_discovered(&input.ids).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn clear_ignored(State(service): State<ControlService>) -> Result<StatusCode> {
    service.mcp().clear_ignored().await?;
    Ok(StatusCode::NO_CONTENT)
}

use tokio_util::sync::CancellationToken;

struct CancelOnDrop(CancellationToken);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

pub async fn check_connectivity(
    State(service): State<ControlService>,
    Json(input): Json<CheckMcpRequest>,
) -> Result<Sse<KeepAliveStream<BatchSseStream>>> {
    let targets = service
        .mcp()
        .resolve_probe_targets(input.server_ids.as_deref(), input.include_disabled)
        .await?;
    let stream = connectivity::start_batch_stream(service.mcp().store().clone(), targets);
    Ok(Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(std::time::Duration::from_secs(10))
            .text("keepalive"),
    ))
}

pub async fn cancel_check(Path(batch_id): Path<String>) -> StatusCode {
    connectivity::cancel_batch(&batch_id);
    StatusCode::NO_CONTENT
}

pub async fn check_spec(
    State(service): State<ControlService>,
    Json(input): Json<CheckMcpSpecRequest>,
) -> Json<ConnectivityResult> {
    let cancel = CancellationToken::new();
    let _guard = CancelOnDrop(cancel.clone());
    Json(connectivity::check_single_spec(service.mcp().store(), input.server_config, cancel).await)
}
