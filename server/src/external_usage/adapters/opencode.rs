//! OpenCode 只读 SQLite 适配器（`~/.local/share/opencode/opencode.db`，语义 `0`）。

use std::{collections::BTreeMap, path::Path};

use serde_json::Value;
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
    let db_path = home
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db");
    if !db_path.is_file() {
        return Ok(SourceSyncStats::default());
    }
    let path_str = db_path.to_string_lossy().to_string();
    let (modified_ms, file_size, bundle_sig) = db_bundle_meta(&db_path).unwrap_or((0, 0, 0));
    let prev = store.external_sync_cursor(&path_str).await?;
    let (last_ts, last_id) =
        parse_composite_cursor(prev.as_ref().and_then(|c| c.parser_state_json.as_deref()));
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
    let fetched = sqlx::query(
        "SELECT id, session_id, time_created, time_updated, data FROM message \
         WHERE (time_updated > ?) OR (time_updated = ? AND id > ?) \
         ORDER BY time_updated ASC, id ASC LIMIT 50000",
    )
    .bind(last_ts)
    .bind(last_ts)
    .bind(&last_id)
    .fetch_all(&pool)
    .await?;
    pool.close().await;

    let hit_limit = fetched.len() >= 50_000;
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let mut max_ts = last_ts;
    let mut max_id = last_id;
    let mut rows = Vec::new();
    for item in fetched {
        let id: String = item.try_get("id")?;
        let session_id: String = item.try_get("session_id")?;
        let time_created: i64 = item.try_get("time_created")?;
        let time_updated: i64 = item.try_get("time_updated")?;
        if time_updated > max_ts || (time_updated == max_ts && id > max_id) {
            max_ts = time_updated;
            max_id = id.clone();
        }
        let data_text: String = item.try_get("data")?;
        let Ok(data) = serde_json::from_str::<Value>(&data_text) else {
            continue;
        };
        if data.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let Some(tokens) = data.get("tokens").and_then(Value::as_object) else {
            continue;
        };
        let input_tokens = tokens.get("input").and_then(Value::as_i64).unwrap_or(0);
        let output_tokens = tokens.get("output").and_then(Value::as_i64).unwrap_or(0);
        let reasoning = tokens.get("reasoning").and_then(Value::as_i64).unwrap_or(0);
        let cache = tokens.get("cache").and_then(Value::as_object);
        let cache_read = cache
            .and_then(|c| c.get("read"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cache_write = cache
            .and_then(|c| c.get("write"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if input_tokens == 0 && output_tokens == 0 && cache_read == 0 {
            continue;
        }
        let raw_model = data
            .get("modelID")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let model_id = resolve_model_name(raw_model, hash_map);
        let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
        let fresh_input = normalize_fresh_input(0, input_tokens, cache_read, cache_write);
        let total = tokens
            .get("total")
            .and_then(Value::as_i64)
            .unwrap_or(fresh_input + cache_read + cache_write + output_tokens);
        let completed_ms = data
            .get("time")
            .and_then(|t| t.get("completed"))
            .and_then(Value::as_i64);
        let duration_ms = completed_ms.map(|end| (end - time_created).max(0));
        let status = if data.get("error").is_some_and(|e| !e.is_null()) {
            "failed"
        } else {
            "completed"
        };
        rows.push(NewExternalUsageRow {
            entry_id: format!("opencode:{id}"),
            semantic_id: format!("opencode:{id}"),
            has_entry_id: true,
            source: "opencode".into(),
            provider_label: data
                .get("providerID")
                .and_then(Value::as_str)
                .unwrap_or("session_log")
                .to_owned(),
            session_id: Some(session_id),
            model_id,
            raw_model_id: raw_model.to_owned(),
            pricing_model,
            reasoning_effort: None,
            status: status.into(),
            created_at_ms: time_created,
            ttfb_ms: None,
            duration_ms,
            input_token_semantics: 0,
            fresh_input_tokens: fresh_input,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cache_write_1h_tokens: 0,
            output_tokens,
            reasoning_tokens: reasoning,
            total_tokens: total,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: path_str.clone(),
        });
    }

    let cursor = ExternalSyncCursor {
        file_path: path_str.clone(),
        source: "opencode".into(),
        last_modified_ms: modified_ms,
        last_file_size: file_size,
        last_line_offset: 0,
        last_byte_offset: None,
        last_tail_fingerprint: if hit_limit { None } else { Some(bundle_sig) },
        parser_state_json: Some(format_composite_cursor(max_ts, &max_id)),
        last_synced_at_ms: now_ms(),
    };
    let written = store
        .commit_external_usage_batch(&path_str, false, &rows, &cursor)
        .await?;
    let mut stats = SourceSyncStats::default();
    stats.add(written);
    Ok(stats)
}

pub(crate) fn parse_composite_cursor(raw: Option<&str>) -> (i64, String) {
    let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return (0, String::new());
    };
    if let Ok(ts) = raw.parse::<i64>() {
        return (ts, String::new());
    }
    if let Ok(val) = serde_json::from_str::<Value>(raw) {
        let ts = val.get("ts").and_then(Value::as_i64).unwrap_or(0);
        let id = val
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        return (ts, id);
    }
    (0, String::new())
}

pub(crate) fn format_composite_cursor(ts: i64, id: &str) -> String {
    serde_json::json!({ "ts": ts, "id": id }).to_string()
}
