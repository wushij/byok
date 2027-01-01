//! DeepSeek Harness（DSH）会话日志适配器（对齐 CC Switch `session_usage_dsh.rs`）。
//!
//! 路径：`~/.dsh/sessions/*/*/session.v4.jsonl.zstd`（或未压缩 `session.v4.jsonl`）。
//! `.zstd` 为多帧首尾相接独立可解文件，必须逐帧解码并容忍末尾未写完的半帧。
//! 语义：`inputTokens` 为**不含缓存**的净输入（语义 `0`），
//! `totalTokens = inputTokens + outputTokens + cacheReadTokens + cacheWriteTokens`。

use std::{
    collections::{BTreeMap, HashMap},
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        cursor::file_meta,
        normalize::{match_pricing_key, parse_timestamp_ms, resolve_model_name},
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

/// zstd 帧魔数（little-endian）。
const ZSTD_MAGIC: [u8; 4] = 0xFD2F_B528_u32.to_le_bytes();
/// 单文件压缩读取上限（64 MiB）与解压总输出上限（128 MiB），防止压缩炸弹或异常日志引发 OOM。
const MAX_DSH_RAW_BYTES: u64 = 64 * 1024 * 1024;
const MAX_DSH_DECOMPRESSED_BYTES: usize = 128 * 1024 * 1024;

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
        let Some(text) = tokio::task::spawn_blocking(move || read_session_text(&path_owned))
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

fn read_session_text(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_DSH_RAW_BYTES {
        tracing::warn!(path = %path.display(), size = meta.len(), "DSH session file exceeds size cap, skipping");
        return None;
    }
    let file = File::open(path).ok()?;
    let mut raw = Vec::new();
    file.take(MAX_DSH_RAW_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_DSH_RAW_BYTES {
        tracing::warn!(path = %path.display(), "DSH session file grew past size cap during read, skipping");
        return None;
    }
    let is_zstd = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("zstd"));
    if !is_zstd {
        return String::from_utf8(raw).ok();
    }
    decode_zstd_frames_checked(&raw)
}

/// 逐帧解压多帧 zstd 会话文件（带输出上限保护）：
/// - 遇解压炸弹超限或非末尾中间帧损坏时返回 `None`，避免调用方用 `replace_file = true` 误删已入库历史；
/// - 仅容忍真正的末尾半帧（文件仍在流式追加写入），尽量解出可读前缀。
fn decode_zstd_frames_checked(raw: &[u8]) -> Option<String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset + 4 <= raw.len() {
        let Some(rel) = find_magic(&raw[offset..]) else {
            break;
        };
        let frame_start = offset + rel;
        let remaining = &raw[frame_start..];
        match zstd::zstd_safe::find_frame_compressed_size(remaining) {
            Ok(frame_len) if frame_len > 0 && frame_len <= remaining.len() => {
                let slice = &remaining[..frame_len];
                let Ok(decoder) = zstd::stream::read::Decoder::new(slice) else {
                    tracing::warn!(
                        frame_start,
                        "DSH zstd decoder init failed, keeping existing rows"
                    );
                    return None;
                };
                let budget = MAX_DSH_DECOMPRESSED_BYTES.saturating_sub(out.len());
                if budget == 0 {
                    tracing::warn!("DSH zstd decompressed size exceeded cap, skipping file");
                    return None;
                }
                let mut frame_buf = Vec::new();
                if decoder
                    .take((budget + 1) as u64)
                    .read_to_end(&mut frame_buf)
                    .is_err()
                {
                    // 中间帧后面还有其他帧魔数说明是损坏而非末尾半帧：跳过本次替换以保护旧数据。
                    if find_magic(&remaining[frame_len..]).is_some() {
                        tracing::warn!(
                            frame_start,
                            "DSH mid-file zstd frame corrupt, keeping existing rows"
                        );
                        return None;
                    }
                    break;
                }
                if frame_buf.len() > budget {
                    tracing::warn!("DSH zstd decompressed size exceeded cap, skipping file");
                    return None;
                }
                out.extend_from_slice(&frame_buf);
                offset = frame_start + frame_len;
            }
            _ => {
                // 若后续字节中还存在另一 zstd 帧魔数，则属于中间损坏帧，不可覆盖删库。
                if find_magic(&remaining[4..]).is_some() {
                    tracing::warn!(
                        frame_start,
                        "DSH mid-file zstd frame boundary corrupt, keeping existing rows"
                    );
                    return None;
                }
                // 真正的末尾半帧：带预算尽力解码已可读前缀。
                let budget = MAX_DSH_DECOMPRESSED_BYTES.saturating_sub(out.len());
                if budget == 0 {
                    return None;
                }
                if let Ok(decoder) = zstd::stream::read::Decoder::new(remaining) {
                    let mut frame_buf = Vec::new();
                    let _ = decoder
                        .single_frame()
                        .take((budget + 1) as u64)
                        .read_to_end(&mut frame_buf);
                    if frame_buf.len() > budget {
                        tracing::warn!(
                            "DSH tail zstd frame exceeded decompressed cap, skipping file"
                        );
                        return None;
                    }
                    out.extend_from_slice(&frame_buf);
                }
                break;
            }
        }
    }
    Some(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
fn decode_zstd_frames(raw: &[u8]) -> String {
    decode_zstd_frames_checked(raw).unwrap_or_default()
}

fn find_magic(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == ZSTD_MAGIC)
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
