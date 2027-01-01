//! Claude Code / Claude Desktop 会话日志适配器（`~/.claude/projects/**/*.jsonl`，语义 `0`）。

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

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
    source: &str,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let root = home.join(".claude").join("projects");
    let files = collect_ext(&root, "jsonl", 5);
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store.external_sync_cursors_for_source(source).await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
            continue;
        };
        let mut rows = Vec::<NewExternalUsageRow>::new();
        let mut row_index = HashMap::<String, usize>::new();
        for (idx, line) in inc.lines.iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if value.get("type").and_then(Value::as_str) != Some("assistant") {
                continue;
            }
            let Some(msg) = value.get("message").and_then(Value::as_object) else {
                continue;
            };
            let raw_model = msg
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim();
            if raw_model.is_empty() || raw_model == "<synthetic>" {
                continue;
            }
            let Some(usage) = msg.get("usage").and_then(Value::as_object) else {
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
                .unwrap_or(0)
                .max(0);
            let cache_write_1h = usage
                .get("cache_creation")
                .and_then(|value| value.get("ephemeral_1h_input_tokens"))
                .and_then(Value::as_i64)
                .unwrap_or(0)
                .clamp(0, cache_write);
            if input_tokens == 0 && output_tokens == 0 && cache_read == 0 && cache_write == 0 {
                continue;
            }
            let fresh_input = normalize_fresh_input(0, input_tokens, cache_read, cache_write);
            let total_tokens = fresh_input
                .saturating_add(cache_read)
                .saturating_add(cache_write)
                .saturating_add(output_tokens);
            let model_id = resolve_model_name(raw_model, hash_map);
            let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
            let created_at_ms = value
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .unwrap_or(inc.modified_ms);
            let msg_id = msg
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let uuid = value
                .get("uuid")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let native_id = msg_id
                .or(uuid)
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{path_str}:{}", inc.start_line_offset + idx as i64));
            let has_entry_id = msg_id.is_some() || uuid.is_some();
            let entry_id = format!("{source}:{native_id}");
            let semantic_id = format!(
                "{source}:{}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{cache_write}",
                created_at_ms / 1000
            );
            let effort = value
                .get("perTurnEffort")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            let status = if value.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true) {
                "failed"
            } else {
                "completed"
            };
            let candidate = NewExternalUsageRow {
                entry_id: entry_id.clone(),
                semantic_id,
                has_entry_id,
                source: source.into(),
                provider_label: "session_log".into(),
                session_id: value
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                model_id,
                raw_model_id: raw_model.to_owned(),
                pricing_model,
                reasoning_effort: effort,
                status: status.into(),
                created_at_ms,
                ttfb_ms: None,
                duration_ms: None,
                input_token_semantics: 0,
                fresh_input_tokens: fresh_input,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cache_write_1h_tokens: cache_write_1h,
                output_tokens,
                reasoning_tokens: 0,
                total_tokens,
                service_tier: None,
                pricing_tier: None,
                shadowed_by_call_id: None,
                source_file: path_str.clone(),
            };
            // 同一消息存在多条流式快照时，批内 O(1) 定位并保留 token 总量/输出最大的一条终态记录。
            if let Some(&pos) = row_index.get(&entry_id) {
                let prev_row = &rows[pos];
                if candidate.output_tokens > prev_row.output_tokens
                    || (candidate.output_tokens == prev_row.output_tokens
                        && candidate.total_tokens >= prev_row.total_tokens)
                {
                    rows[pos] = candidate;
                }
            } else {
                row_index.insert(entry_id, rows.len());
                rows.push(candidate);
            }
        }
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: source.into(),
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
