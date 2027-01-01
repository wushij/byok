//! WorkBuddy 会话日志适配器（`~/.workbuddy/projects/**/*.jsonl`，原始语义 `1`）。

use std::{collections::BTreeMap, path::Path};

use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        cursor::read_jsonl_incremental,
        normalize::{
            match_pricing_key, normalize_fresh_input, parse_timestamp_ms, resolve_model_name,
        },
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
    let root = home.join(".workbuddy").join("projects");
    let files = collect_ext(&root, "jsonl", 5);
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store.external_sync_cursors_for_source("workbuddy").await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
            continue;
        };
        let mut rows = Vec::new();
        for (idx, line) in inc.lines.iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let pd = value.get("providerData").and_then(Value::as_object);
            let usage = value
                .get("message")
                .and_then(|m| m.get("usage"))
                .or_else(|| pd.and_then(|p| p.get("usage")))
                .and_then(Value::as_object);
            let Some(usage) = usage else {
                continue;
            };
            let input_tokens = usage
                .get("input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let output_tokens = usage
                .get("output_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cache_read = usage
                .get("cache_read_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cache_write = usage
                .get("cache_creation_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if input_tokens == 0 && output_tokens == 0 {
                continue;
            }
            let raw_model = pd
                .and_then(|p| p.get("requestModelId").or_else(|| p.get("model")))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let model_id = resolve_model_name(raw_model, hash_map);
            let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
            let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
            let total = usage
                .get("total_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(fresh_input + cache_read + cache_write + output_tokens);
            let created_at_ms = value
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .unwrap_or(inc.modified_ms);
            let session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("s");
            let native_id = value
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .unwrap_or_else(|| {
                    format!("{}:{}", session_id, inc.start_line_offset + idx as i64)
                });
            rows.push(NewExternalUsageRow {
                entry_id: format!("workbuddy:{session_id}:{native_id}"),
                semantic_id: format!("workbuddy:{session_id}:{native_id}"),
                has_entry_id: true,
                source: "workbuddy".into(),
                provider_label: "session_log".into(),
                session_id: Some(session_id.to_owned()),
                model_id,
                raw_model_id: raw_model.to_owned(),
                pricing_model,
                reasoning_effort: None,
                status: "completed".into(),
                created_at_ms,
                ttfb_ms: None,
                duration_ms: None,
                input_token_semantics: 1,
                fresh_input_tokens: fresh_input,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cache_write_1h_tokens: 0,
                output_tokens,
                reasoning_tokens: 0,
                total_tokens: total,
                service_tier: None,
                pricing_tier: None,
                shadowed_by_call_id: None,
                source_file: path_str.clone(),
            });
        }
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "workbuddy".into(),
            last_modified_ms: inc.modified_ms,
            last_file_size: inc.file_size,
            last_line_offset: inc.end_line_offset,
            last_byte_offset: Some(inc.end_byte_offset),
            last_tail_fingerprint: Some(inc.end_tail_fingerprint),
            parser_state_json: None,
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, inc.full_reload, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(stats)
}
