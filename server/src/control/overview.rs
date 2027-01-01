//! Implements control dashboard overview endpoints.
//! HTTP handler for the desktop overview aggregates.

use axum::{
    extract::{Query, State},
    Json,
};
use serde::Deserialize;

use crate::{model::Overview, Result};

use super::ControlService;

#[derive(Debug, Default, Deserialize)]
pub struct OverviewRange {
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    model_hashes: Option<String>,
    bucket_ms: Option<i64>,
    /// 逗号分隔的来源过滤器（`"byok"` 表示 BYOK 自身出口，其余为外部 Agent ID）。
    sources: Option<String>,
    /// 客户端本地时区相对 UTC 的偏移（毫秒，例如东八区为 `+28800000`），仅作用于日粒度分桶。
    tz_offset_ms: Option<i64>,
}

pub async fn get(
    State(service): State<ControlService>,
    Query(range): Query<OverviewRange>,
) -> Result<Json<Overview>> {
    Ok(Json(
        service
            .overview_with_sources_tz(
                range.start_ms,
                range.end_ms,
                range.model_hashes.as_deref(),
                range.bucket_ms,
                range.sources.as_deref(),
                range.tz_offset_ms.unwrap_or(0),
            )
            .await?,
    ))
}
