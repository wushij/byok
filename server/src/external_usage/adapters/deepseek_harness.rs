//! DeepSeek Harness（DSH）会话日志适配器（对齐 CC Switch `session_usage_dsh.rs`）。
//!
//! 路径：`~/.dsh/sessions/*/*/session.v4.jsonl.zstd`（或未压缩 `session.v4.jsonl`）。
//! `.zstd` 为多帧首尾相接独立可解文件，必须逐帧解码并容忍末尾未写完的半帧。
//! 语义：`inputTokens` 为**不含缓存**的净输入（语义 `0`），
//! `totalTokens = inputTokens + outputTokens + cacheReadTokens + cacheWriteTokens`。

use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        cursor::{file_meta, read_session_text_checked},
        normalize::{match_pricing_key, parse_timestamp_ms, resolve_model_name},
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
    let root = home.join(".dsh").join("sessions");
    let mut files: Vec<PathBuf> = collect_ext(&root, "zstd", 4);
    files.extend(collect_ext(&root, "jsonl", 4));
    files.sort();
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store
        .external_sync_cursors_for_source("deepseek_harness")
        .await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let (modified_ms, file_size) = file_meta(&path).unwrap_or((0, 0));
        let prev = cursors.get(&path_str);
        if prev.is_some_and(|c| c.last_file_size == file_size && c.last_modified_ms == modified_ms)
        {
            continue;
        }
        let path_owned = path.clone();
        let Some(text) =
            tokio::task::spawn_blocking(move || read_session_text_checked(&path_owned))
                .await
                .ok()
                .flatten()
        else {
            continue;
        };
        let session_id = path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .map(str::to_owned);
        let rows = parse_dsh_lines(
            &text,
            &path_str,
            session_id.as_deref(),
            modified_ms,
            hash_map,
            &pricing_refs,
        );
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "deepseek_harness".into(),
            last_modified_ms: modified_ms,
            last_file_size: file_size,
            last_line_offset: rows.len() as i64,
            last_byte_offset: None,
            last_tail_fingerprint: None,
            parser_state_json: None,
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, true, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(stats)
}

#[cfg(test)]
fn decode_zstd_frames(raw: &[u8]) -> String {
    crate::external_usage::cursor::decode_zstd_frames_checked(raw).unwrap_or_default()
}

fn parse_dsh_lines(
    text: &str,
    path_str: &str,
    session_id: Option<&str>,
    fallback_ms: i64,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> Vec<NewExternalUsageRow> {
    let mut current_effort: Option<String> = None;
    let mut current_model: Option<String> = None;
    let mut current_provider: Option<String> = None;
    let mut step_starts = HashMap::<(i64, i64), i64>::new();
    let mut rows = Vec::new();

    for (idx, line) in text.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let event_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        let event_ms = value
            .get("time")
            .or_else(|| value.get("timestamp"))
            .and_then(parse_timestamp_ms);
        let data = value.get("data").and_then(Value::as_object);

        match event_type {
            "request/header" => {
                if let Some(cfg) = data
                    .and_then(|d| d.get("header"))
                    .and_then(|h| h.get("config"))
                    .and_then(Value::as_object)
                {
                    if let Some(effort) = cfg
                        .get("reasoningEffort")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        current_effort = Some(effort.to_owned());
                    }
                    if let Some(m) = cfg
                        .get("model")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        current_model = Some(m.to_owned());
                    }
                    if let Some(p) = cfg
                        .get("provider")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        current_provider = Some(p.to_owned());
                    }
                }
            }
            "step/start" => {
                if let (Some(d), Some(ts)) = (data, event_ms) {
                    let turn = d.get("turn").and_then(Value::as_i64).unwrap_or(0);
                    let step = d.get("step").and_then(Value::as_i64).unwrap_or(0);
                    step_starts.insert((turn, step), ts);
                }
            }
            "assistant/message" => {
                let Some(d) = data else { continue };
                let Some(usage) = d.get("usage").and_then(Value::as_object) else {
                    continue;
                };
                let (fresh_input, output, cache_read, cache_write, total) =
                    extract_dsh_usage(usage);
                if fresh_input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                    continue;
                }
                let msg = d.get("message").and_then(Value::as_object);
                let src = msg.and_then(|m| m.get("source")).and_then(Value::as_object);
                let raw_model = src
                    .and_then(|s| s.get("model"))
                    .or_else(|| d.get("model"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(current_model.as_deref())
                    .unwrap_or("deepseek");
                let provider = src
                    .and_then(|s| s.get("provider"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(current_provider.as_deref())
                    .unwrap_or("session_log");
                let created_at_ms = event_ms.unwrap_or(fallback_ms);
                let turn = d.get("turn").and_then(Value::as_i64).unwrap_or(0);
                let step = d.get("step").and_then(Value::as_i64).unwrap_or(0);
                let started = step_starts.get(&(turn, step)).copied();
                let duration_ms = started.map(|s| (created_at_ms - s).max(0));
                let ttfb_ms = started.and_then(|s| {
                    let first_chunk =
                        d.get("stream").and_then(Value::as_array).and_then(|arr| {
                            arr.iter()
                                .filter_map(|item| {
                                    item.get("time")
                                        .or_else(|| item.get("timestamp"))
                                        .and_then(parse_timestamp_ms)
                                })
                                .min()
                        })?;
                    (first_chunk >= s).then_some(first_chunk - s)
                });
                let native_id = msg
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let entry_id = match native_id {
                    Some(id) => format!("deepseek_harness:{id}"),
                    None => format!("deepseek_harness:{}:{idx}", session_id.unwrap_or(path_str)),
                };
                let semantic_id = match native_id {
                    Some(id) => format!("deepseek_harness:{id}"),
                    None => format!(
                        "deepseek_harness:{}:{raw_model}:{fresh_input}:{output}:{cache_read}:{cache_write}",
                        created_at_ms / 1000
                    ),
                };
                let model_id = resolve_model_name(raw_model, hash_map);
                let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
                rows.push(NewExternalUsageRow {
                    entry_id,
                    semantic_id,
                    has_entry_id: native_id.is_some(),
                    source: "deepseek_harness".into(),
                    provider_label: provider.to_owned(),
                    session_id: session_id.map(str::to_owned),
                    model_id,
                    raw_model_id: raw_model.to_owned(),
                    pricing_model,
                    reasoning_effort: current_effort.clone(),
                    status: "completed".into(),
                    created_at_ms,
                    ttfb_ms,
                    duration_ms,
                    // DSH 原始 inputTokens 为不含缓存的净输入（语义 0）。
                    input_token_semantics: 0,
                    fresh_input_tokens: fresh_input,
                    cache_read_tokens: cache_read,
                    cache_write_tokens: cache_write,
                    cache_write_1h_tokens: 0,
                    output_tokens: output,
                    reasoning_tokens: 0,
                    total_tokens: total,
                    service_tier: None,
                    pricing_tier: None,
                    shadowed_by_call_id: None,
                    source_file: path_str.to_owned(),
                });
            }
            "compaction/summary" => {
                let Some(d) = data else { continue };
                let Some(usage) = d.get("usage").and_then(Value::as_object) else {
                    continue;
                };
                let (fresh_input, output, cache_read, cache_write, total) =
                    extract_dsh_usage(usage);
                if fresh_input == 0 && output == 0 && cache_read == 0 && cache_write == 0 {
                    continue;
                }
                let raw_model = d
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(current_model.as_deref())
                    .unwrap_or("deepseek");
                let provider = d
                    .get("provider")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .or(current_provider.as_deref())
                    .unwrap_or("session_log");
                let created_at_ms = event_ms.unwrap_or(fallback_ms);
                let compaction_id = d
                    .get("compactionId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let entry_id = match compaction_id {
                    Some(id) => format!("deepseek_harness:compact:{id}"),
                    None => format!(
                        "deepseek_harness:compact:{}:{idx}",
                        session_id.unwrap_or(path_str)
                    ),
                };
                let model_id = resolve_model_name(raw_model, hash_map);
                let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
                rows.push(NewExternalUsageRow {
                    entry_id: entry_id.clone(),
                    semantic_id: entry_id,
                    has_entry_id: compaction_id.is_some(),
                    source: "deepseek_harness".into(),
                    provider_label: provider.to_owned(),
                    session_id: session_id.map(str::to_owned),
                    model_id,
                    raw_model_id: raw_model.to_owned(),
                    pricing_model,
                    reasoning_effort: current_effort.clone(),
                    status: "completed".into(),
                    created_at_ms,
                    ttfb_ms: None,
                    duration_ms: None,
                    input_token_semantics: 0,
                    fresh_input_tokens: fresh_input,
                    cache_read_tokens: cache_read,
                    cache_write_tokens: cache_write,
                    cache_write_1h_tokens: 0,
                    output_tokens: output,
                    reasoning_tokens: 0,
                    total_tokens: total,
                    service_tier: None,
                    pricing_tier: None,
                    shadowed_by_call_id: None,
                    source_file: path_str.to_owned(),
                });
            }
            _ => {}
        }
    }
    rows
}

fn extract_dsh_usage(usage: &serde_json::Map<String, Value>) -> (i64, i64, i64, i64, i64) {
    let fresh_input = usage
        .get("inputTokens")
        .or_else(|| usage.get("input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let output = usage
        .get("outputTokens")
        .or_else(|| usage.get("output_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let cache_read = usage
        .get("cacheReadTokens")
        .or_else(|| usage.get("cache_read_input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let cache_write = usage
        .get("cacheWriteTokens")
        .or_else(|| usage.get("cache_creation_input_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .max(0);
    let total = usage
        .get("totalTokens")
        .or_else(|| usage.get("total_tokens"))
        .and_then(Value::as_i64)
        .unwrap_or(fresh_input + output + cache_read + cache_write)
        .max(0);
    (fresh_input, output, cache_read, cache_write, total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::external_usage::cursor::{decode_zstd_frames_checked, ZSTD_MAGIC};

    #[test]
    fn decodes_multiframe_zstd_and_fresh_input_dsh_events() {
        let f1 = r#"{"type":"request/header","time":1700000000000,"data":{"header":{"config":{"provider":"deepseek-account","model":"deepseek-flash","reasoningEffort":"high"}}}}
{"type":"step/start","time":1700000001000,"data":{"turn":1,"step":1}}
"#;
        let f2 = r#"{"type":"assistant/message","time":1700000004000,"data":{"turn":1,"step":1,"message":{"id":"m1","source":{"provider":"deepseek-account","model":"deepseek-flash"}},"usage":{"inputTokens":182,"outputTokens":294,"cacheReadTokens":9984,"cacheWriteTokens":0,"totalTokens":10460},"stream":[{"time":1700000001800}]}}
{"type":"compaction/summary","time":1700000009000,"data":{"compactionId":"c1","provider":"deepseek-account","model":"deepseek-flash","usage":{"inputTokens":50,"outputTokens":20,"cacheReadTokens":1000}}}
"#;
        let mut blob = zstd::bulk::compress(f1.as_bytes(), 1).unwrap();
        blob.extend_from_slice(&zstd::bulk::compress(f2.as_bytes(), 1).unwrap());
        // 追加半截坏帧模拟写入中文件，不应丢弃前两帧
        blob.extend_from_slice(&ZSTD_MAGIC);
        blob.extend_from_slice(&[0x01, 0x02]);

        let text = decode_zstd_frames(&blob);
        let rows = parse_dsh_lines(
            &text,
            "/tmp/session.v4.jsonl.zstd",
            Some("sess-1"),
            0,
            &BTreeMap::new(),
            &["deepseek-flash"],
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].entry_id, "deepseek_harness:m1");
        assert_eq!(rows[0].input_token_semantics, 0);
        assert_eq!(rows[0].fresh_input_tokens, 182);
        assert_eq!(rows[0].cache_read_tokens, 9984);
        assert_eq!(rows[0].output_tokens, 294);
        assert_eq!(rows[0].total_tokens, 10460);
        assert_eq!(rows[0].duration_ms, Some(3000));
        assert_eq!(rows[0].ttfb_ms, Some(800));
        assert_eq!(rows[0].reasoning_effort.as_deref(), Some("high"));
        assert_eq!(rows[0].provider_label, "deepseek-account");
        assert_eq!(rows[1].entry_id, "deepseek_harness:compact:c1");
        assert_eq!(rows[1].fresh_input_tokens, 50);
    }

    #[test]
    fn decodes_frame_whose_compressed_payload_contains_zstd_magic() {
        let mut payload =
            b"{\"type\":\"step/start\",\"time\":1700000001000,\"data\":{\"turn\":1,\"step\":1}}\n"
                .to_vec();
        // 级别 0/无压缩时原始字节直接进入帧载荷，验证不会因载荷含 ZSTD_MAGIC 而被截断。
        let mut marker_frame = Vec::from(
            &b"{\"type\":\"request/header\",\"time\":1700000000000,\"data\":{\"note\":\""[..],
        );
        marker_frame.extend_from_slice(&ZSTD_MAGIC);
        marker_frame.extend_from_slice(
            b"\",\"header\":{\"config\":{\"provider\":\"ds\",\"model\":\"deepseek-flash\"}}}}\n",
        );
        let mut compressed = zstd::bulk::compress(&marker_frame, 0).unwrap();
        // 若压缩器未保留魔数，仍直接校验 find_frame_compressed_size 切分多帧正确
        compressed.extend_from_slice(&zstd::bulk::compress(&payload, 1).unwrap());
        payload.clear();
        let text = decode_zstd_frames(&compressed);
        assert!(text.contains("\"type\":\"request/header\""));
        assert!(text.contains("\"type\":\"step/start\""));
    }

    #[test]
    fn corrupt_mid_file_zstd_frame_returns_none_instead_of_truncating_history() {
        let mut corrupt = Vec::from(&ZSTD_MAGIC[..]);
        corrupt.extend_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF, 0x00, 0x01]);
        let valid = zstd::bulk::compress(b"{\"type\":\"assistant/message\"}\n", 1).unwrap();
        corrupt.extend_from_slice(&valid);
        assert_eq!(decode_zstd_frames_checked(&corrupt), None);
    }
}
