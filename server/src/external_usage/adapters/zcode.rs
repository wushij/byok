//! ZCode 只读 SQLite 适配器（`~/.zcode/cli/db/db.sqlite` 的 `model_usage` 表，语义 `1`）。

use std::{collections::BTreeMap, path::Path};

use sqlx::{
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
    Row,
};

use crate::{
    external_usage::{
        adapters::SourceSyncStats,
        cursor::db_bundle_meta,
        normalize::{match_pricing_key, normalize_fresh_input, resolve_model_name},
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

pub async fn sync(
    store: &Store,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let db_path = home.join(".zcode").join("cli").join("db").join("db.sqlite");
    if !db_path.is_file() {
        return Ok(SourceSyncStats::default());
    }
    let path_str = db_path.to_string_lossy().to_string();
    let (modified_ms, file_size, bundle_sig) = db_bundle_meta(&db_path).unwrap_or((0, 0, 0));
    let prev = store.external_sync_cursor(&path_str).await?;
    let (last_started, last_id) = crate::external_usage::adapters::opencode::parse_composite_cursor(
        prev.as_ref().and_then(|c| c.parser_state_json.as_deref()),
    );
    if prev
        .as_ref()
        .is_some_and(|c| c.last_tail_fingerprint == Some(bundle_sig))
    {
        return Ok(SourceSyncStats::default());
    }

    let options = SqliteConnectOptions::new()
        .filename(&db_path)
        .read_only(true);
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(options)
        .await?;
    let fetched = if last_started > 0 {
        // 使用 `(started_at, id)` 复合游标消除同时间戳满额活锁，并单独纳入 `started_at IS NULL` 记录防止漏扫。
        sqlx::query(
            "SELECT id, session_id, provider_id, model_id, variant, status, started_at, \
             duration_ms, time_to_first_token_ms, input_tokens, output_tokens, reasoning_tokens, \
             cache_creation_input_tokens, cache_read_input_tokens, provider_total_tokens, \
             computed_total_tokens, cancelled_by_user \
             FROM model_usage \
             WHERE started_at > ? OR (started_at = ? AND id > ?) OR started_at IS NULL \
             ORDER BY COALESCE(started_at, 0) ASC, id ASC LIMIT 100000",
        )
        .bind(last_started)
        .bind(last_started)
        .bind(&last_id)
        .fetch_all(&pool)
        .await?
    } else {
        sqlx::query(
            "SELECT id, session_id, provider_id, model_id, variant, status, started_at, \
             duration_ms, time_to_first_token_ms, input_tokens, output_tokens, reasoning_tokens, \
             cache_creation_input_tokens, cache_read_input_tokens, provider_total_tokens, \
             computed_total_tokens, cancelled_by_user \
             FROM model_usage ORDER BY COALESCE(started_at, 0) ASC, id ASC LIMIT 100000",
        )
        .fetch_all(&pool)
        .await?
    };
    pool.close().await;

    let hit_limit = fetched.len() >= 100_000;
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let mut max_started = last_started;
    let mut max_id = last_id;
    let mut blocked_ts: Option<(i64, String)> = None;
    let mut rows = Vec::with_capacity(fetched.len());
    for item in fetched {
        let id: String = item.try_get("id")?;
        let started_at: i64 = item.try_get::<Option<i64>, _>("started_at")?.unwrap_or(0);
        let cancelled = item
            .try_get::<Option<i64>, _>("cancelled_by_user")?
            .unwrap_or(0)
            != 0;
        let raw_status: String = item
            .try_get::<Option<String>, _>("status")?
            .unwrap_or_else(|| "completed".into());
        let is_in_flight = !cancelled
            && matches!(
                raw_status.as_str(),
                "running" | "pending" | "in_progress" | "queued" | "streaming"
            );
        if is_in_flight {
            // 非终态请求暂缓入库并锁定复合游标在其之前，避免永久固化为 failed 或漏采终态用量。
            if blocked_ts
                .as_ref()
                .is_none_or(|(bs, bid)| started_at < *bs || (started_at == *bs && id < *bid))
            {
                blocked_ts = Some((started_at, id.clone()));
            }
            continue;
        }
        if blocked_ts.is_none()
            && (started_at > max_started || (started_at == max_started && id > max_id))
        {
            max_started = started_at;
            max_id = id.clone();
        }
        let raw_model: String = item
            .try_get::<Option<String>, _>("model_id")?
            .unwrap_or_else(|| "unknown".into());
        let model_id = resolve_model_name(&raw_model, hash_map);
        let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
        let input_tokens = item.try_get::<Option<i64>, _>("input_tokens")?.unwrap_or(0);
        let cache_read = item
            .try_get::<Option<i64>, _>("cache_read_input_tokens")?
            .unwrap_or(0);
        let cache_write = item
            .try_get::<Option<i64>, _>("cache_creation_input_tokens")?
            .unwrap_or(0);
        let output_tokens = item
            .try_get::<Option<i64>, _>("output_tokens")?
            .unwrap_or(0);
        let reasoning_tokens = item
            .try_get::<Option<i64>, _>("reasoning_tokens")?
            .unwrap_or(0);
        if input_tokens == 0 && output_tokens == 0 {
            continue;
        }
        let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
        let total_tokens = item
            .try_get::<Option<i64>, _>("provider_total_tokens")?
            .or(item.try_get::<Option<i64>, _>("computed_total_tokens")?)
            .unwrap_or(
                fresh_input
                    .saturating_add(cache_read)
                    .saturating_add(cache_write)
                    .saturating_add(output_tokens),
            );
        let status = if cancelled || raw_status == "cancelled" {
            "cancelled"
        } else if raw_status == "completed" || raw_status == "ok" || raw_status == "success" {
            "completed"
        } else {
            "failed"
        };
        rows.push(NewExternalUsageRow {
            entry_id: format!("zcode:{id}"),
            semantic_id: format!("zcode:{id}"),
            has_entry_id: true,
            source: "zcode".into(),
            provider_label: item
                .try_get::<Option<String>, _>("provider_id")?
                .unwrap_or_else(|| "session_log".into()),
            session_id: item.try_get("session_id")?,
            model_id,
            raw_model_id: raw_model,
            pricing_model,
            reasoning_effort: item.try_get("variant")?,
            status: status.into(),
            created_at_ms: started_at,
            ttfb_ms: item.try_get("time_to_first_token_ms")?,
            duration_ms: item.try_get("duration_ms")?,
            input_token_semantics: 1,
            fresh_input_tokens: fresh_input,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cache_write_1h_tokens: 0,
            output_tokens,
            reasoning_tokens,
            total_tokens,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: path_str.clone(),
        });
    }

    let cursor = ExternalSyncCursor {
        file_path: path_str.clone(),
        source: "zcode".into(),
        last_modified_ms: modified_ms,
        last_file_size: file_size,
        last_line_offset: 0,
        last_byte_offset: None,
        last_tail_fingerprint: if hit_limit || blocked_ts.is_some() {
            None
        } else {
            Some(bundle_sig)
        },
        parser_state_json: Some(
            crate::external_usage::adapters::opencode::format_composite_cursor(
                max_started,
                &max_id,
            ),
        ),
        last_synced_at_ms: now_ms(),
    };
    let written = store
        .commit_external_usage_batch(&path_str, false, &rows, &cursor)
        .await?;
    let mut stats = SourceSyncStats::default();
    stats.add(written);
    Ok(stats)
}
