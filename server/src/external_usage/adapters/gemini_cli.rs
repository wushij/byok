//! Gemini CLI 会话日志适配器（`~/.gemini/tmp/*/chats/*.jsonl` / `*.json`）。

use std::{collections::BTreeMap, fs::File, io::Read, path::Path};

use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_gemini_chats, SourceSyncStats},
        cursor::{file_meta, read_jsonl_incremental},
        normalize::{
            match_pricing_key, normalize_fresh_input, parse_timestamp_ms, resolve_model_name,
        },
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

const MAX_GEMINI_JSON_BYTES: u64 = 64 * 1024 * 1024;

pub async fn sync(
    store: &Store,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let files = collect_gemini_chats(&home.join(".gemini").join("tmp"));
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store.external_sync_cursors_for_source("gemini_cli").await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let is_json = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
        let mut session_id: Option<String> = prev
            .and_then(|c| c.parser_state_json.as_deref())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .and_then(|v| {
                v.get("session_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
        let mut rows = Vec::new();
        let (replace_file, modified_ms, file_size, end_line_offset, end_byte_offset, end_tail_fp) =
            if is_json {
                // `.json` 是整文件对象而非逐行 JSONL，按整文件读取并在变更时替换提交。
                let Ok((mod_ms, size)) = file_meta(&path) else {
                    continue;
                };
                if size < 0 || size as u64 > MAX_GEMINI_JSON_BYTES {
                    continue;
                }
                if prev.is_some_and(|c| c.last_file_size == size && c.last_modified_ms == mod_ms) {
                    continue;
                }
                let Ok(file) = File::open(&path) else {
                    continue;
                };
                let mut raw = Vec::new();
                if file
                    .take(MAX_GEMINI_JSON_BYTES + 1)
                    .read_to_end(&mut raw)
                    .is_err()
                    || raw.len() as u64 > MAX_GEMINI_JSON_BYTES
                {
                    continue;
                }
                let Ok(value) = serde_json::from_slice::<Value>(&raw) else {
                    continue;
                };
                // 整文件替换必须先清旧游标的 session_id，防止重写后去掉 sessionId 仍继承旧值。
                session_id = None;
                if let Some(sid) = value
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    session_id = Some(sid.to_owned());
                }
                collect_value_rows(
                    &value,
                    0,
                    &mut session_id,
                    &path_str,
                    mod_ms,
                    hash_map,
                    &pricing_refs,
                    &mut rows,
                );
                (true, mod_ms, size, rows.len() as i64, None, None)
            } else {
                let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
                    continue;
                };
                if inc.full_reload {
                    session_id = None;
                }
                for (idx, line) in inc.lines.iter().enumerate() {
                    let Ok(value) = serde_json::from_str::<Value>(line) else {
                        continue;
                    };
                    let line_no = inc.start_line_offset + idx as i64;
                    collect_value_rows(
                        &value,
                        line_no,
                        &mut session_id,
                        &path_str,
                        inc.modified_ms,
                        hash_map,
                        &pricing_refs,
                        &mut rows,
                    );
                }
                (
                    inc.full_reload,
                    inc.modified_ms,
                    inc.file_size,
                    inc.end_line_offset,
                    Some(inc.end_byte_offset),
                    Some(inc.end_tail_fingerprint),
                )
            };
        let parser_state_json = session_id
            .as_deref()
            .map(|sid| serde_json::json!({ "session_id": sid }).to_string());
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "gemini_cli".into(),
            last_modified_ms: modified_ms,
            last_file_size: file_size,
            last_line_offset: end_line_offset,
            last_byte_offset: end_byte_offset,
            last_tail_fingerprint: end_tail_fp,
            parser_state_json,
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, replace_file, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(stats)
}

#[allow(clippy::too_many_arguments)]
fn collect_value_rows(
    value: &Value,
    line_no: i64,
    session_id: &mut Option<String>,
    path_str: &str,
    fallback_ms: i64,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
    rows: &mut Vec<NewExternalUsageRow>,
) {
    if let Some(sid) = value
        .get("sessionId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        *session_id = Some(sid.to_owned());
    }
    if let Some(tokens) = value.get("tokens").and_then(Value::as_object) {
        let id_key = line_no.to_string();
        if let Some(row) = build_row(
            value,
            tokens,
            session_id.as_deref(),
            path_str,
            &id_key,
            fallback_ms,
            hash_map,
            pricing_refs,
        ) {
            rows.push(row);
        }
    } else if let Some(messages) = value.get("messages").and_then(Value::as_array) {
        for (msg_idx, entry) in messages.iter().enumerate() {
            if let Some(tokens) = entry.get("tokens").and_then(Value::as_object) {
                let id_key = format!("{line_no}:{msg_idx}");
                if let Some(row) = build_row(
                    entry,
                    tokens,
                    session_id.as_deref(),
                    path_str,
                    &id_key,
                    fallback_ms,
                    hash_map,
                    pricing_refs,
                ) {
                    rows.push(row);
                }
            }
        }
    } else if let Some(patch) = value.get("$set").and_then(Value::as_object) {
        for (patch_key, entry) in patch {
            if let Some(tokens) = entry.get("tokens").and_then(Value::as_object) {
                let id_key = format!("{line_no}:{patch_key}");
                if let Some(row) = build_row(
                    entry,
                    tokens,
                    session_id.as_deref(),
                    path_str,
                    &id_key,
                    fallback_ms,
                    hash_map,
                    pricing_refs,
                ) {
                    rows.push(row);
                }
            } else if let Some(messages) = entry.as_array() {
                for (msg_idx, msg) in messages.iter().enumerate() {
                    if let Some(tokens) = msg.get("tokens").and_then(Value::as_object) {
                        let id_key = format!("{line_no}:{patch_key}:{msg_idx}");
                        if let Some(row) = build_row(
                            msg,
                            tokens,
                            session_id.as_deref(),
                            path_str,
                            &id_key,
                            fallback_ms,
                            hash_map,
                            pricing_refs,
                        ) {
                            rows.push(row);
                        }
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_row(
    obj: &Value,
    tokens: &serde_json::Map<String, Value>,
    session_id: Option<&str>,
    path_str: &str,
    id_key: &str,
    fallback_ms: i64,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> Option<NewExternalUsageRow> {
    let input = tokens
        .get("input")
        .or_else(|| tokens.get("input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let output = tokens
        .get("output")
        .or_else(|| tokens.get("output_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let cache_read = tokens
        .get("cached")
        .or_else(|| tokens.get("cache_read_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let thoughts = tokens
        .get("thoughts")
        .or_else(|| tokens.get("reasoning_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    if input == 0 && output == 0 {
        return None;
    }
    let raw_model = obj.get("model").and_then(Value::as_str).unwrap_or("gemini");
    let model_id = resolve_model_name(raw_model, hash_map);
    let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
    let fresh_input = normalize_fresh_input(1, input, cache_read, 0);
    let total = tokens
        .get("total")
        .and_then(Value::as_i64)
        .unwrap_or_else(|| {
            fresh_input
                .saturating_add(cache_read)
                .saturating_add(output)
                .saturating_add(thoughts)
        });
    let created_at_ms = obj
        .get("timestamp")
        .and_then(parse_timestamp_ms)
        .unwrap_or(fallback_ms);
    let sid = session_id.unwrap_or("s");
    let explicit_id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let native_id = explicit_id
        .map(str::to_owned)
        .unwrap_or_else(|| format!("{sid}:{id_key}"));
    Some(NewExternalUsageRow {
        entry_id: format!("gemini_cli:{native_id}"),
        semantic_id: format!(
            "gemini_cli:{sid}:{}:{id_key}:{model_id}:{fresh_input}:{output}:{cache_read}:{thoughts}",
            created_at_ms / 1000
        ),
        has_entry_id: explicit_id.is_some(),
        source: "gemini_cli".into(),
        provider_label: "session_log".into(),
        session_id: session_id.map(str::to_owned),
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
        cache_write_tokens: 0,
        cache_write_1h_tokens: 0,
        output_tokens: output,
        reasoning_tokens: thoughts,
        total_tokens: total,
        service_tier: None,
        pricing_tier: None,
        shadowed_by_call_id: None,
        source_file: path_str.to_owned(),
    })
}
