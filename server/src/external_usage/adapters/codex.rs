//! Codex 会话日志适配器（`~/.codex/sessions` 与 `archived_sessions`，语义 `1`）。

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        codex_pricing::{compute_pricing_tier, SpeedTier},
        cursor::read_jsonl_incremental,
        normalize::{
            match_pricing_key, normalize_fresh_input, parse_timestamp_ms, resolve_model_name,
        },
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct CodexParserState {
    session_id: Option<String>,
    current_model: Option<String>,
    current_effort: Option<String>,
    current_service_tier: Option<String>,
}

pub async fn sync(
    store: &Store,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let mut files = collect_ext(&home.join(".codex").join("sessions"), "jsonl", 6);
    files.extend(collect_ext(
        &home.join(".codex").join("archived_sessions"),
        "jsonl",
        6,
    ));
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store.external_sync_cursors_for_source("codex").await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
            continue;
        };
        let mut state: CodexParserState = if inc.full_reload {
            CodexParserState::default()
        } else {
            prev.and_then(|c| c.parser_state_json.as_deref())
                .and_then(|s| serde_json::from_str(s).ok())
                .unwrap_or_default()
        };
        let mut rows = Vec::new();
        for (idx, line) in inc.lines.iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let line_type = value.get("type").and_then(Value::as_str).unwrap_or("");
            let payload = value.get("payload").and_then(Value::as_object);
            if line_type == "session_meta" {
                if let Some(p) = payload {
                    if let Some(id) = p
                        .get("id")
                        .or_else(|| p.get("session_id"))
                        .and_then(Value::as_str)
                    {
                        state.session_id = Some(id.to_owned());
                    }
                }
                continue;
            }
            if line_type == "turn_context" {
                if let Some(p) = payload {
                    if let Some(m) = p.get("model").and_then(Value::as_str) {
                        state.current_model = Some(m.to_owned());
                    }
                    if let Some(e) = p.get("effort").and_then(Value::as_str) {
                        state.current_effort = Some(e.to_owned());
                    }
                    if let Some(tier_val) = p.get("service_tier") {
                        state.current_service_tier = SpeedTier::parse(tier_val.as_str())
                            .as_db_str()
                            .map(str::to_owned);
                    }
                }
                continue;
            }
            let Some(p) = payload else {
                continue;
            };
            // `thread_settings_applied` 为完整快照：顶层显式 null 不应阻断读取 `settings.service_tier`；均缺失则回退标准档。
            if p.get("type").and_then(Value::as_str) == Some("thread_settings_applied") {
                let tier = p.get("service_tier").and_then(Value::as_str).or_else(|| {
                    p.get("settings")
                        .and_then(|s| s.get("service_tier"))
                        .and_then(Value::as_str)
                });
                state.current_service_tier = SpeedTier::parse(tier).as_db_str().map(str::to_owned);
                continue;
            }
            if p.get("type").and_then(Value::as_str) != Some("token_count") {
                continue;
            }
            let Some(last) = p
                .get("info")
                .and_then(|info| info.get("last_token_usage"))
                .and_then(Value::as_object)
            else {
                continue;
            };
            let input_tokens = last
                .get("input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let output_tokens = last
                .get("output_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cache_read = last
                .get("cached_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cache_write = last
                .get("cache_write_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let reasoning = last
                .get("reasoning_output_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if input_tokens == 0 && output_tokens == 0 {
                continue;
            }
            let raw_model = state.current_model.as_deref().unwrap_or("unknown");
            let model_id = resolve_model_name(raw_model, hash_map);
            let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
            let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
            let total_tokens = last
                .get("total_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(fresh_input + cache_read + cache_write + output_tokens);
            let created_at_ms = value
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .unwrap_or(inc.modified_ms);
            let line_no = inc.start_line_offset + idx as i64;
            let sid = state.session_id.as_deref().unwrap_or("unknown");
            let entry_id = format!("codex:{sid}:{line_no}");
            let created_sec = created_at_ms / 1000;
            let semantic_id = format!(
                "codex:{sid}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{created_sec}"
            );
            let speed = SpeedTier::parse(state.current_service_tier.as_deref());
            let total_input = fresh_input
                .saturating_add(cache_read)
                .saturating_add(cache_write);
            let pricing_tier =
                compute_pricing_tier("codex", &model_id, speed, created_at_ms, total_input)
                    .map(str::to_owned);
            rows.push(NewExternalUsageRow {
                entry_id,
                semantic_id,
                has_entry_id: true,
                source: "codex".into(),
                provider_label: "session_log".into(),
                session_id: state.session_id.clone(),
                model_id,
                raw_model_id: raw_model.to_owned(),
                pricing_model,
                reasoning_effort: state.current_effort.clone(),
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
                reasoning_tokens: reasoning,
                total_tokens,
                service_tier: speed.as_db_str().map(str::to_owned),
                pricing_tier,
                shadowed_by_call_id: None,
                source_file: path_str.clone(),
            });
        }
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "codex".into(),
            last_modified_ms: inc.modified_ms,
            last_file_size: inc.file_size,
            last_line_offset: inc.end_line_offset,
            last_byte_offset: Some(inc.end_byte_offset),
            last_tail_fingerprint: Some(inc.end_tail_fingerprint),
            parser_state_json: serde_json::to_string(&state).ok(),
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, inc.full_reload, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(stats)
}
