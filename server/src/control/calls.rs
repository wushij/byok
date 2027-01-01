//! Implements provider call inspection endpoints.
use axum::{
    extract::{Path, Query, State},
    Json,
};
use serde::Deserialize;

use crate::Result;

use super::{CallDetail, CallSummary, ControlService};

#[derive(Deserialize)]
pub struct CallQuery {
    #[serde(default = "default_limit")]
    limit: i64,
    #[serde(default)]
    per_client: bool,
}

pub async fn list(
    State(service): State<ControlService>,
    Query(query): Query<CallQuery>,
) -> Result<Json<Vec<CallSummary>>> {
    let calls = if query.per_client {
        service.calls_per_client(query.limit).await?
    } else {
        service.calls(query.limit).await?
    };
    Ok(Json(calls))
}

#[derive(Deserialize)]
pub struct CallPageQuery {
    #[serde(default = "default_page")]
    page: i64,
    #[serde(default = "default_page_size")]
    page_size: i64,
    source: Option<String>,
    route: Option<String>,
    model: Option<String>,
    status: Option<String>,
    q: Option<String>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
}

pub async fn page(
    State(service): State<ControlService>,
    Query(query): Query<CallPageQuery>,
) -> Result<Json<crate::store::UnifiedCallPage>> {
    let settings = service.store.external_usage_settings().await?;
    let page = service
        .store
        .unified_calls_page(&crate::store::UnifiedCallFilter {
            page: query.page.clamp(1, 10_000),
            page_size: query.page_size.clamp(10, 200),
            source: query.source.map(|s| s.trim().to_ascii_lowercase()),
            route: query.route.map(|s| s.trim().to_ascii_lowercase()),
            model: query.model.map(|s| s.trim().to_owned()),
            status: query.status.map(|s| s.trim().to_ascii_lowercase()),
            query: query.q.map(|s| s.chars().take(200).collect()),
            start_ms: query.start_ms,
            end_ms: query.end_ms,
            include_external: settings.merges_external(),
            enabled_external_sources: settings.enabled_sources,
        })
        .await?;
    Ok(Json(page))
}

pub async fn detail(
    State(service): State<ControlService>,
    Path(call_id): Path<String>,
) -> Result<Json<CallDetail>> {
    Ok(Json(service.call(&call_id).await?))
}

fn default_limit() -> i64 {
    100
}

fn default_page() -> i64 {
    1
}

fn default_page_size() -> i64 {
    50
}
