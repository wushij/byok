//! Qoder CLI 会话日志适配器（`~/.qoder/projects/**/*.jsonl` 与 `~/.qoder-cn/projects/**/*.jsonl`）。
//!
//! 对齐 CC Switch `session_usage_qoder.rs`：字段名虽沿用 Anthropic 风格，但 `input_tokens`
//! 已包含缓存读取与缓存写入（语义 `1`），同步时统一扣减为净输入，并保留 1h 缓存写入子集。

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
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    for (edition, dir_name) in [("qoder", ".qoder"), ("qoder-cn", ".qoder-cn")] {
        let root = home.join(dir_name).join("projects");
        if !root.is_dir() {
            continue;
        }
        sync_edition(store, edition, &root, hash_map, &pricing_refs, &mut stats).await?;
    }
    Ok(stats)
}

async fn sync_edition(
    store: &Store,
    edition: &str,
    root: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
    stats: &mut SourceSyncStats,
) -> Result<()> {
    let files = collect_ext(root, "jsonl", 5);
    let cursors = store.external_sync_cursors_for_source("qoder_cli").await?;
    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
            continue;
        };
        let fallback_session = path
            .file_stem()
            .and_then(|v| v.to_str())
            .unwrap_or("unknown");
        let rows = parse_qoder_lines(
            edition,
            &inc.lines,
            &path_str,
            fallback_session,
            inc.modified_ms,
            hash_map,
            pricing_refs,
        );
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "qoder_cli".into(),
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
    Ok(())
}

fn parse_qoder_lines(
    edition: &str,
    lines: &[String],
    path_str: &str,
    fallback_session: &str,
    fallback_ms: i64,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> Vec<NewExternalUsageRow> {
    // 同一条消息可能输出多条流式快照，按 entry_id 仅保留 Token 最完整的一份。
    let mut pending: BTreeMap<String, NewExternalUsageRow> = BTreeMap::new();
    for line in lines {
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) != Some("assistant")
            || record.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(message) = record.get("message") else {
            continue;
        };
        let Some(usage) = message.get("usage").and_then(Value::as_object) else {
            continue;
        };
        let Some(identity) = [
            message.get("id").and_then(Value::as_str),
            record.get("requestId").and_then(Value::as_str),
            record.get("uuid").and_then(Value::as_str),
        ]
        .into_iter()
        .flatten()
        .find(|id| !id.is_empty()) else {
            continue;
        };
        let input_tokens = usage
            .get("input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        let output_tokens = usage
            .get("output_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        let cache_read = usage
            .get("cache_read_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        let cache_write = usage
            .get("cache_creation_input_tokens")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .max(0);
        if input_tokens == 0 && output_tokens == 0 && cache_read == 0 && cache_write == 0 {
            continue;
        }
        let cache_write_1h = usage
            .get("cache_creation")
            .and_then(|v| v.get("ephemeral_1h_input_tokens"))
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .clamp(0, cache_write);
        let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
        let total_tokens = fresh_input
            .saturating_add(cache_read)
            .saturating_add(cache_write)
            .saturating_add(output_tokens);
        let custom_provider = record
            .get("customProviderId")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty());
        let raw_model = message
            .get("model")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let stripped = custom_provider
            .and_then(|id| raw_model.strip_prefix(&format!("{id}/")))
            .unwrap_or(raw_model);
        let model_id = resolve_model_name(stripped, hash_map);
        let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
        let created_at_ms = record
            .get("timestamp")
            .and_then(parse_timestamp_ms)
            .unwrap_or(fallback_ms);
        let session_id = record
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or(fallback_session);
        let entry_id = format!("{edition}:{identity}");
        let row = NewExternalUsageRow {
            entry_id: entry_id.clone(),
            semantic_id: format!(
                "{edition}:{session_id}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{}",
                created_at_ms / 1000
            ),
            has_entry_id: true,
            source: "qoder_cli".into(),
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
            cache_write_1h_tokens: cache_write_1h,
            output_tokens,
            reasoning_tokens: 0,
            total_tokens,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: path_str.to_owned(),
        };
        let replace = pending
            .get(&entry_id)
            .is_none_or(|existing| row.total_tokens >= existing.total_tokens);
        if replace {
            pending.insert(entry_id, row);
        }
    }
    pending.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_qoder_jsonl_deduping_snapshots_and_stripping_custom_provider_prefix() {
        let lines = vec![
            serde_json::json!({
                "type": "assistant",
                "sessionId": "s1",
                "customProviderId": "my-prov",
                "timestamp": "2026-12-31T10:00:00Z",
                "message": {
                    "id": "m1",
                    "model": "my-prov/claude-sonnet-4-6",
                    "usage": { "input_tokens": 500, "output_tokens": 10, "cache_read_input_tokens": 300 }
                }
            })
            .to_string(),
            serde_json::json!({
                "type": "assistant",
                "sessionId": "s1",
                "customProviderId": "my-prov",
                "timestamp": "2026-12-31T10:00:00Z",
                "message": {
                    "id": "m1",
                    "model": "my-prov/claude-sonnet-4-6",
                    "usage": {
                        "input_tokens": 1_000,
                        "output_tokens": 120,
                        "cache_read_input_tokens": 600,
                        "cache_creation_input_tokens": 100,
                        "cache_creation": { "ephemeral_1h_input_tokens": 40 }
                    }
                }
            })
            .to_string(),
        ];
        let rows = parse_qoder_lines(
            "qoder",
            &lines,
            "a.jsonl",
            "fallback",
            0,
            &BTreeMap::new(),
            &[],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model_id, "claude-sonnet-4-6");
        assert_eq!(rows[0].fresh_input_tokens, 300);
        assert_eq!(rows[0].cache_read_tokens, 600);
        assert_eq!(rows[0].cache_write_tokens, 100);
        assert_eq!(rows[0].cache_write_1h_tokens, 40);
        assert_eq!(rows[0].output_tokens, 120);
    }
}
