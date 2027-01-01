//! Codex 会话日志适配器（`~/.codex/sessions` 与 `archived_sessions`，支持 `.jsonl` 与 `.jsonl.zst`，语义 `1`）。

use std::{collections::BTreeMap, path::Path};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        codex_pricing::{compute_pricing_tier, SpeedTier},
        cursor::{file_meta, is_zstd_path, read_jsonl_incremental, read_session_text_checked},
        normalize::{
            match_pricing_key, normalize_fresh_input, parse_timestamp_ms, resolve_model_name,
        },
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

/// 解析器版本号：升至 `3` 后自动重扫旧游标 `.jsonl`/`.zst` 文件，应用镜像 `token_count` 延迟去重与 `official`/慢请求消影。
const CODEX_PARSER_VERSION: u32 = 3;
/// `token_usage_record` 与紧随镜像 `token_count` 的最大时间差（毫秒），覆盖流式输出与工具调用延迟。
const MIRROR_EVENT_WINDOW_MS: u64 = 600_000;
/// 待匹配 `token_usage_record` 有界队列上限，防止并发/乱序或无关 `token_count` 插入时覆盖丢失。
const MAX_PENDING_USAGE_RECORDS: usize = 8;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct PendingUsageRecord {
    fresh_input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    created_at_ms: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct CodexParserState {
    #[serde(default)]
    version: u32,
    session_id: Option<String>,
    current_model: Option<String>,
    current_effort: Option<String>,
    current_service_tier: Option<String>,
    /// 保留有界窗口内的待匹配记录，避免多笔记录连写或中间插入无关 `token_count` 时误丢导致双算。
    #[serde(default)]
    pending_usage_records: Vec<PendingUsageRecord>,
    /// 兼容旧版本游标中的单槽位字段，反序列化时自动迁入 `pending_usage_records`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_usage_record: Option<PendingUsageRecord>,
}

fn parse_cursor_state(prev: Option<&ExternalSyncCursor>) -> CodexParserState {
    let mut state = prev
        .and_then(|c| c.parser_state_json.as_deref())
        .and_then(|s| serde_json::from_str::<CodexParserState>(s).ok())
        .unwrap_or_default();
    if let Some(legacy) = state.last_usage_record.take() {
        push_pending_usage(&mut state.pending_usage_records, legacy);
    }
    state
}

fn push_pending_usage(queue: &mut Vec<PendingUsageRecord>, record: PendingUsageRecord) {
    let now_ts = record.created_at_ms;
    queue.retain(|item| now_ts.abs_diff(item.created_at_ms) <= MIRROR_EVENT_WINDOW_MS);
    if queue.len() >= MAX_PENDING_USAGE_RECORDS {
        let drop_count = queue.len() + 1 - MAX_PENDING_USAGE_RECORDS;
        queue.drain(0..drop_count);
    }
    queue.push(record);
}

fn consume_matching_pending_usage(
    queue: &mut Vec<PendingUsageRecord>,
    fresh_input: i64,
    output: i64,
    cache_read: i64,
    cache_write: i64,
    created_at_ms: i64,
) -> bool {
    queue.retain(|item| created_at_ms.abs_diff(item.created_at_ms) <= MIRROR_EVENT_WINDOW_MS);
    if let Some(pos) = queue.iter().position(|item| {
        item.fresh_input == fresh_input
            && item.output == output
            && item.cache_read == cache_read
            && item.cache_write == cache_write
    }) {
        queue.remove(pos);
        return true;
    }
    false
}

pub async fn sync(
    store: &Store,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let sessions_dir = home.join(".codex").join("sessions");
    let archived_dir = home.join(".codex").join("archived_sessions");
    let mut files = collect_ext(&sessions_dir, "jsonl", 6);
    files.extend(collect_ext(&sessions_dir, "zst", 6));
    files.extend(collect_ext(&archived_dir, "jsonl", 6));
    files.extend(collect_ext(&archived_dir, "zst", 6));
    files.sort();
    files.dedup();
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store.external_sync_cursors_for_source("codex").await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let prev_state = parse_cursor_state(prev);
        let needs_reparse = prev.is_some() && prev_state.version < CODEX_PARSER_VERSION;

        if is_zstd_path(&path) {
            let Ok((modified_ms, file_size)) = file_meta(&path) else {
                continue;
            };
            if !needs_reparse
                && prev.is_some_and(|c| {
                    c.last_file_size == file_size && c.last_modified_ms == modified_ms
                })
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
            let mut state = CodexParserState {
                version: CODEX_PARSER_VERSION,
                ..CodexParserState::default()
            };
            let rows = parse_codex_lines(
                text.lines(),
                0,
                modified_ms,
                &path_str,
                &mut state,
                hash_map,
                &pricing_refs,
            );
            let cursor = ExternalSyncCursor {
                file_path: path_str.clone(),
                source: "codex".into(),
                last_modified_ms: modified_ms,
                last_file_size: file_size,
                last_line_offset: rows.len() as i64,
                last_byte_offset: None,
                last_tail_fingerprint: None,
                parser_state_json: serde_json::to_string(&state).ok(),
                last_synced_at_ms: now_ms(),
            };
            let written = store
                .commit_external_usage_batch(&path_str, true, &rows, &cursor)
                .await?;
            stats.add(written);
            continue;
        }

        // 旧版本游标触发一次整文件重读，确保补回历史 `token_usage_record` 事件并消除旧 `entry_id` 冲突。
        let inc_prev = if needs_reparse { None } else { prev };
        let Ok(Some(inc)) = read_jsonl_incremental(&path, inc_prev) else {
            continue;
        };
        let mut state = if inc.full_reload {
            CodexParserState::default()
        } else {
            prev_state
        };
        state.version = CODEX_PARSER_VERSION;
        let rows = parse_codex_lines(
            inc.lines.iter().map(String::as_str),
            inc.start_line_offset,
            inc.modified_ms,
            &path_str,
            &mut state,
            hash_map,
            &pricing_refs,
        );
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

fn parse_codex_lines<'a>(
    lines: impl Iterator<Item = &'a str>,
    start_line_offset: i64,
    fallback_ms: i64,
    path_str: &str,
    state: &mut CodexParserState,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> Vec<NewExternalUsageRow> {
    let mut rows = Vec::new();
    for (idx, line) in lines.enumerate() {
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
        // 新版 Codex 每笔请求（含压缩回合）会写入独立 `token_usage_record`；
        // 记录最近一笔签名供紧随的镜像 `token_count` 去重，避免双算又绝不漏掉 `last_token_usage` 归零的压缩请求。
        if line_type == "token_usage_record" {
            if let Some(id) = p
                .get("session_id")
                .or_else(|| p.get("thread_id"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty())
            {
                if state.session_id.is_none() {
                    state.session_id = Some(id.to_owned());
                }
            }
            let Some(usage) = p.get("usage").and_then(Value::as_object) else {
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
                .get("cached_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let cache_write = usage
                .get("cache_write_input_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let reasoning = usage
                .get("reasoning_output_tokens")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            if input_tokens == 0 && output_tokens == 0 {
                continue;
            }
            let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
            let created_at_ms = value
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .unwrap_or(fallback_ms);
            push_pending_usage(
                &mut state.pending_usage_records,
                PendingUsageRecord {
                    fresh_input,
                    output: output_tokens,
                    cache_read,
                    cache_write,
                    created_at_ms,
                },
            );
            let raw_model = p
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(state.current_model.as_deref())
                .unwrap_or("unknown");
            let response_id = p
                .get("response_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let total_tokens = usage
                .get("total_tokens")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| {
                    fresh_input
                        .saturating_add(cache_read)
                        .saturating_add(cache_write)
                        .saturating_add(output_tokens)
                });
            let line_no = start_line_offset + idx as i64;
            rows.push(build_codex_row(
                state,
                raw_model,
                response_id,
                line_no,
                created_at_ms,
                fresh_input,
                cache_read,
                cache_write,
                output_tokens,
                reasoning,
                total_tokens,
                path_str,
                hash_map,
                pricing_refs,
            ));
            continue;
        }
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
        let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
        let created_at_ms = value
            .get("timestamp")
            .and_then(parse_timestamp_ms)
            .unwrap_or(fallback_ms);
        if consume_matching_pending_usage(
            &mut state.pending_usage_records,
            fresh_input,
            output_tokens,
            cache_read,
            cache_write,
            created_at_ms,
        ) {
            continue;
        }
        let raw_model = state.current_model.as_deref().unwrap_or("unknown");
        let total_tokens = last
            .get("total_tokens")
            .and_then(Value::as_i64)
            .unwrap_or_else(|| {
                fresh_input
                    .saturating_add(cache_read)
                    .saturating_add(cache_write)
                    .saturating_add(output_tokens)
            });
        let line_no = start_line_offset + idx as i64;
        rows.push(build_codex_row(
            state,
            raw_model,
            None,
            line_no,
            created_at_ms,
            fresh_input,
            cache_read,
            cache_write,
            output_tokens,
            reasoning,
            total_tokens,
            path_str,
            hash_map,
            pricing_refs,
        ));
    }
    rows
}

#[allow(clippy::too_many_arguments)]
fn build_codex_row(
    state: &CodexParserState,
    raw_model: &str,
    response_id: Option<&str>,
    line_no: i64,
    created_at_ms: i64,
    fresh_input: i64,
    cache_read: i64,
    cache_write: i64,
    output_tokens: i64,
    reasoning: i64,
    total_tokens: i64,
    path_str: &str,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> NewExternalUsageRow {
    let model_id = resolve_model_name(raw_model, hash_map);
    let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
    let sid = state.session_id.as_deref().unwrap_or("unknown");
    let entry_id = match response_id {
        Some(rid) => format!("codex:{sid}:{rid}"),
        None => format!("codex:{sid}:{line_no}"),
    };
    let created_sec = created_at_ms / 1000;
    let semantic_id =
        format!("codex:{sid}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{created_sec}");
    let speed = SpeedTier::parse(state.current_service_tier.as_deref());
    let total_input = fresh_input
        .saturating_add(cache_read)
        .saturating_add(cache_write);
    let pricing_tier = compute_pricing_tier("codex", &model_id, speed, created_at_ms, total_input)
        .map(str::to_owned);
    NewExternalUsageRow {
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
        source_file: path_str.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_token_usage_record_deduping_mirror_token_count_and_keeping_compaction() {
        let lines = [
            r#"{"timestamp":"2026-12-30T08:52:40.000Z","type":"session_meta","payload":{"id":"sess-1"}}"#,
            r#"{"timestamp":"2026-12-30T08:52:40.100Z","type":"turn_context","payload":{"model":"ccs-openai/gpt-6.3-astra","effort":"xhigh"}}"#,
            // 普通回合：token_usage_record 后间隔 48s 才落盘相同值的镜像 token_count，仍应只记 1 条。
            r#"{"timestamp":"2026-12-30T08:52:41.291Z","type":"token_usage_record","payload":{"response_id":"resp-1","model":"ccs-openai/gpt-6.3-astra","usage":{"input_tokens":13851,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":210,"reasoning_output_tokens":0,"total_tokens":14061}}}"#,
            r#"{"timestamp":"2026-12-30T08:53:29.306Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":13851,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":210,"reasoning_output_tokens":0,"total_tokens":14061}}}}"#,
            // 压缩回合：token_usage_record 使用真实模型 gpt-6-luna，随后 token_count.last_token_usage 归零，仍应保留该笔用量。
            r#"{"timestamp":"2026-12-30T08:54:31.884Z","type":"token_usage_record","payload":{"response_id":"resp-2","model":"gpt-6-luna","usage":{"input_tokens":14156,"cached_input_tokens":13776,"cache_write_input_tokens":0,"output_tokens":843,"reasoning_output_tokens":54,"total_tokens":14999}}}"#,
            r#"{"timestamp":"2026-12-30T08:54:31.919Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":0,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0,"reasoning_output_tokens":0,"total_tokens":14881}}}}"#,
            // 旧版纯 token_count 回合：无前置 token_usage_record，应正常记录。
            r#"{"timestamp":"2026-12-30T08:55:00.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":2000,"cached_input_tokens":1500,"cache_write_input_tokens":0,"output_tokens":50,"total_tokens":2050}}}}"#,
        ];
        let mut state = CodexParserState {
            version: CODEX_PARSER_VERSION,
            ..CodexParserState::default()
        };
        let rows = parse_codex_lines(
            lines.into_iter(),
            0,
            0,
            "/tmp/codex.jsonl",
            &mut state,
            &BTreeMap::new(),
            &["gpt-6.3-astra", "gpt-6-luna"],
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].entry_id, "codex:sess-1:resp-1");
        assert_eq!(rows[0].pricing_model.as_deref(), Some("gpt-6.3-astra"));
        assert_eq!(rows[1].entry_id, "codex:sess-1:resp-2");
        assert_eq!(rows[1].model_id, "gpt-6-luna");
        assert_eq!(rows[1].fresh_input_tokens, 380);
        assert_eq!(rows[1].cache_read_tokens, 13776);
        assert_eq!(rows[1].output_tokens, 843);
        assert_eq!(rows[2].fresh_input_tokens, 500);
        assert_eq!(rows[2].output_tokens, 50);
    }

    #[test]
    fn pending_usage_queue_handles_interleaved_and_unrelated_token_counts() {
        let lines = [
            r#"{"timestamp":"2026-12-30T09:00:00.000Z","type":"session_meta","payload":{"id":"sess-q"}}"#,
            r#"{"timestamp":"2026-12-30T09:00:00.100Z","type":"turn_context","payload":{"model":"gpt-6.3-astra"}}"#,
            // 连续写入两笔 token_usage_record（A、B），中间插入一条无关 token_count（X），再乱序抵达镜像 token_count（A、B）。
            r#"{"timestamp":"2026-12-30T09:00:01.000Z","type":"token_usage_record","payload":{"response_id":"resp-a","usage":{"input_tokens":1000,"cached_input_tokens":0,"output_tokens":11}}}"#,
            r#"{"timestamp":"2026-12-30T09:00:02.000Z","type":"token_usage_record","payload":{"response_id":"resp-b","usage":{"input_tokens":2000,"cached_input_tokens":0,"output_tokens":22}}}"#,
            r#"{"timestamp":"2026-12-30T09:00:03.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":3000,"cached_input_tokens":0,"output_tokens":33}}}}"#,
            r#"{"timestamp":"2026-12-30T09:00:04.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":1000,"cached_input_tokens":0,"output_tokens":11}}}}"#,
            r#"{"timestamp":"2026-12-30T09:00:05.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":2000,"cached_input_tokens":0,"output_tokens":22}}}}"#,
        ];
        let mut state = CodexParserState {
            version: CODEX_PARSER_VERSION,
            ..CodexParserState::default()
        };
        let rows = parse_codex_lines(
            lines.into_iter(),
            0,
            0,
            "/tmp/codex_interleaved.jsonl",
            &mut state,
            &BTreeMap::new(),
            &["gpt-6.3-astra"],
        );
        // 应精确产 3 条（A、B、X），A 与 B 绝不能因覆盖或误吞而被双算。
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].entry_id, "codex:sess-q:resp-a");
        assert_eq!(rows[1].entry_id, "codex:sess-q:resp-b");
        assert_eq!(rows[2].fresh_input_tokens, 3000);
        assert!(state.pending_usage_records.is_empty());
    }

    #[test]
    fn reads_compressed_codex_jsonl_zst_and_updates_probe() {
        let dir = tempfile::tempdir().unwrap();
        let archived = dir.path().join(".codex").join("archived_sessions");
        std::fs::create_dir_all(&archived).unwrap();
        let raw = concat!(
            r#"{"timestamp":"2026-09-12T10:00:00.000Z","type":"session_meta","payload":{"id":"z1"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-12T10:00:01.000Z","type":"turn_context","payload":{"model":"gpt-6.3-astra"}}"#,
            "\n",
            r#"{"timestamp":"2026-09-12T10:00:02.000Z","type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":1000,"cached_input_tokens":600,"output_tokens":120}}}}"#,
            "\n"
        );
        let compressed = zstd::bulk::compress(raw.as_bytes(), 1).unwrap();
        let zst_path = archived.join("rollout-2026-09-12-z1.jsonl.zst");
        std::fs::write(&zst_path, compressed).unwrap();

        let (detected, count, _) =
            crate::external_usage::adapters::probe_source("codex", dir.path(), None);
        assert!(detected);
        assert_eq!(count, 1);

        let text = read_session_text_checked(&zst_path).unwrap();
        let mut state = CodexParserState {
            version: CODEX_PARSER_VERSION,
            ..CodexParserState::default()
        };
        let rows = parse_codex_lines(
            text.lines(),
            0,
            0,
            &zst_path.to_string_lossy(),
            &mut state,
            &BTreeMap::new(),
            &["gpt-6.3-astra"],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model_id, "gpt-6.3-astra");
        assert_eq!(rows[0].fresh_input_tokens, 400);
        assert_eq!(rows[0].cache_read_tokens, 600);
        assert_eq!(rows[0].output_tokens, 120);
    }
}
