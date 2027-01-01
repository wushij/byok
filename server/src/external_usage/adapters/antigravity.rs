//! Antigravity SQLite + Protobuf 适配器（`~/.gemini/antigravity{,-ide}/conversations/*.db`，语义 `2`）。
//!
//! 只读取 `conversations/*.db` 中的 `steps.metadata` 与 `gen_metadata.data`，
//! 绝不遍历 `brain/` 下的数万个附件文件。字段号经本机 `step 1998` 与对照库逐项核实：
//! - `metadata.1` = started_at Timestamp
//! - `metadata.6` = first_token_at Timestamp
//! - `metadata.7`/`8` = completed_at Timestamp
//! - `metadata.9` = usage (`9.2`=fresh_input, `9.3`=output, `9.5`=cache_read, `9.9`=reasoning)
//! - `metadata.20.3` = `gen_metadata.idx` → `gen_metadata.data.3.28` = 模型名字符串

use std::{collections::BTreeMap, path::Path};

use sqlx::{
    sqlite::{SqliteConnectOptions, SqliteConnection},
    Connection, Row,
};

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        cursor::db_bundle_meta,
        normalize::{match_pricing_key, resolve_model_name},
    },
    store::{now_ms, ExternalSyncCursor, FileUsageBatch, NewExternalUsageRow, Store},
    Result,
};

const ANTIGRAVITY_BATCH_FILES: usize = 50;
const ANTIGRAVITY_BATCH_ROWS: usize = 2_000;
/// 活跃步骤等待 `status = 3` 与 `gen_metadata` 落盘的最长宽限期（5 分钟）；
/// 超时仍缺失时才允许回退兜底模型并推进游标，避免对历史残缺步骤无限重扫。
const ANTIGRAVITY_METADATA_GRACE_MS: i64 = 5 * 60_000;
/// 游标解析器版本前缀：升级后自动对旧裸数字游标执行一次整文件替换重读，
/// 防止历史记录永久停留在旧版兜底模型名（如 `'antigravity'`）。
const ANTIGRAVITY_PARSER_PREFIX: &str = "ag-v2:";

fn parse_cursor_state(raw: Option<&str>) -> (i64, bool) {
    match raw.and_then(|s| s.strip_prefix(ANTIGRAVITY_PARSER_PREFIX)) {
        Some(rest) => (rest.parse::<i64>().unwrap_or(-1), false),
        None if raw.is_some() => (-1, true),
        None => (-1, false),
    }
}

fn format_cursor_state(max_idx: i64) -> String {
    format!("{ANTIGRAVITY_PARSER_PREFIX}{max_idx}")
}

pub async fn sync(
    store: &Store,
    home: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let mut files = collect_ext(
        &home
            .join(".gemini")
            .join("antigravity")
            .join("conversations"),
        "db",
        1,
    );
    files.extend(collect_ext(
        &home
            .join(".gemini")
            .join("antigravity-ide")
            .join("conversations"),
        "db",
        1,
    ));
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();
    let cursors = store
        .external_sync_cursors_for_source("antigravity")
        .await?;
    let mut pending = Vec::<FileUsageBatch>::with_capacity(ANTIGRAVITY_BATCH_FILES);
    let mut pending_rows = 0usize;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let Ok((modified_ms, file_size, bundle_sig)) = db_bundle_meta(&path) else {
            continue;
        };
        let prev = cursors.get(&path_str);
        let (last_idx, needs_reparse) =
            parse_cursor_state(prev.and_then(|c| c.parser_state_json.as_deref()));
        if !needs_reparse && prev.is_some_and(|c| c.last_tail_fingerprint == Some(bundle_sig)) {
            continue;
        }
        let conv_id = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("unknown")
            .to_owned();

        let options = SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .busy_timeout(std::time::Duration::ZERO);
        let Ok(mut conn) = SqliteConnection::connect_with(&options).await else {
            continue;
        };
        let Ok(step_rows) = sqlx::query(
            "SELECT idx, status, metadata FROM steps WHERE idx > ? AND metadata IS NOT NULL ORDER BY idx ASC",
        )
        .bind(last_idx)
        .fetch_all(&mut conn)
        .await
        else {
            let _ = conn.close().await;
            continue;
        };
        if step_rows.is_empty() {
            let _ = conn.close().await;
            // 读完后复核数据库与 WAL 指纹：读取期间若文件变动，不推进游标，留待下一轮稳态重读。
            if db_bundle_meta(&path)
                .ok()
                .is_none_or(|(_, _, after_sig)| after_sig != bundle_sig)
            {
                continue;
            }
            // 无新增 usage 步骤时仍推进文件签名与版本前缀，但不传 replace_file=true 防止误清空历史记录。
            pending.push(FileUsageBatch {
                source_file: path_str.clone(),
                replace_file: false,
                rows: Vec::new(),
                cursor: ExternalSyncCursor {
                    file_path: path_str,
                    source: "antigravity".into(),
                    last_modified_ms: modified_ms,
                    last_file_size: file_size,
                    last_line_offset: last_idx,
                    last_byte_offset: None,
                    last_tail_fingerprint: Some(bundle_sig),
                    parser_state_json: Some(format_cursor_state(last_idx)),
                    last_synced_at_ms: now_ms(),
                },
            });
            if pending.len() >= ANTIGRAVITY_BATCH_FILES {
                let written = store.commit_external_usage_files(&pending).await?;
                stats.inserted += written.inserted;
                stats.dedup_skipped += written.dedup_skipped;
                stats.shadowed += written.shadowed;
                pending.clear();
                pending_rows = 0;
            }
            continue;
        }
        // 先单遍解析新拉取的 steps.metadata 并收集实际引用的 gen_idx，
        // 随后按 INTEGER PRIMARY KEY 分块点查 gen_metadata，避免每次活跃更新都全表读取 3MB+ BLOB。
        let scan_now_ms = now_ms();
        let mut foreign_indices = Vec::<i64>::new();
        let mut defer_from_idx: Option<i64> = None;
        let mut parsed_steps = Vec::new();
        let mut gen_indices = Vec::<i64>::new();
        for step in step_rows {
            let Ok(idx) = step.try_get::<i64, _>("idx") else {
                continue;
            };
            let status = step.try_get::<i64, _>("status").unwrap_or(3);
            let Ok(meta) = step.try_get::<Vec<u8>, _>("metadata") else {
                continue;
            };
            let Some(parsed) = decode_step_metadata(&meta) else {
                continue;
            };
            // 全 0 token 步骤可能尚在流式生成中，不在此处推进游标，待后续文件更新补填后重扫。
            if parsed.fresh_input == 0 && parsed.output == 0 && parsed.cache_read == 0 {
                continue;
            }
            // 跳过从其他会话克隆过来的外源步骤（`metadata.20.4`），防止跨会话重复计费。
            if parsed
                .source_session
                .as_deref()
                .is_some_and(|origin| is_foreign_step(&conv_id, origin))
            {
                foreign_indices.push(idx);
                continue;
            }
            let step_ts = parsed.started_ms.unwrap_or(modified_ms);
            // 活跃步骤尚未落盘完成（status != 3）且在宽限期内时截断游标，避免半成品入库。
            if status != 3 && is_within_metadata_grace(scan_now_ms, step_ts) {
                defer_from_idx = Some(defer_from_idx.map_or(idx, |prev| prev.min(idx)));
                break;
            }
            if let Some(gidx) = parsed.gen_idx {
                gen_indices.push(gidx);
            }
            parsed_steps.push((idx, parsed));
        }
        gen_indices.sort_unstable();
        gen_indices.dedup();

        let mut model_by_gen = BTreeMap::<i64, (String, Option<String>)>::new();
        let mut timing_by_gen = BTreeMap::<i64, (Option<i64>, Option<i64>)>::new();
        let mut gen_failed = false;
        for chunk in gen_indices.chunks(400) {
            let placeholders = std::iter::repeat_n("?", chunk.len())
                .collect::<Vec<_>>()
                .join(", ");
            let sql = format!(
                "SELECT idx, data FROM gen_metadata WHERE idx IN ({placeholders}) AND data IS NOT NULL"
            );
            let mut query = sqlx::query(&sql);
            for gidx in chunk {
                query = query.bind(*gidx);
            }
            let gen_rows = match query.fetch_all(&mut conn).await {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::warn!(
                        path = %path.display(),
                        %error,
                        "antigravity gen_metadata query failed; deferring cursor advance"
                    );
                    gen_failed = true;
                    break;
                }
            };
            for gen_row in gen_rows {
                if let (Ok(gidx), Ok(blob)) = (
                    gen_row.try_get::<i64, _>("idx"),
                    gen_row.try_get::<Vec<u8>, _>("data"),
                ) {
                    if let Some(info) = decode_gen_metadata(&blob) {
                        if let Some(model) = info.model {
                            model_by_gen.insert(gidx, (model, info.effort));
                        }
                        if info.ttfb_ms.is_some() || info.duration_ms.is_some() {
                            timing_by_gen.insert(gidx, (info.ttfb_ms, info.duration_ms));
                        }
                    }
                }
            }
        }
        let _ = conn.close().await;
        if gen_failed {
            continue;
        }
        // 读前/读后复核 `db + wal` 指纹：读取期间 Antigravity 恰好写入或 checkpoint 时不推进游标，避免漏扫。
        if db_bundle_meta(&path)
            .ok()
            .is_none_or(|(_, _, after_sig)| after_sig != bundle_sig)
        {
            continue;
        }

        // 若存在引用了 gen_idx 但在宽限期内仍查不到模型名的活跃步骤，
        // 说明 Antigravity 刚写完 steps 尚未补写 gen_metadata；在此处截断游标并清掉指纹，
        // 留待下一轮扫描自动补齐，防止永久固化成兜底模型 `'antigravity'`。
        let mut rows = Vec::with_capacity(parsed_steps.len());
        let mut final_max_idx = last_idx;
        for (idx, parsed) in parsed_steps {
            let step_ts = parsed.started_ms.unwrap_or(modified_ms);
            let missing_model = parsed
                .gen_idx
                .is_some_and(|gidx| !model_by_gen.contains_key(&gidx));
            if missing_model && is_within_metadata_grace(scan_now_ms, step_ts) {
                defer_from_idx = Some(defer_from_idx.map_or(idx, |prev| prev.min(idx)));
                break;
            }
            final_max_idx = final_max_idx.max(idx);
            let gen_model = parsed.gen_idx.and_then(|gidx| model_by_gen.get(&gidx));
            let raw_model = gen_model.map(|(m, _)| m.as_str()).unwrap_or("antigravity");
            let reasoning_effort = gen_model
                .and_then(|(_, e)| e.clone())
                .or_else(|| extract_effort_suffix(raw_model));
            let (gen_ttfb, gen_duration) = parsed
                .gen_idx
                .and_then(|gidx| timing_by_gen.get(&gidx))
                .copied()
                .unwrap_or((None, None));
            let model_id = resolve_model_name(raw_model, hash_map);
            let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
            let fresh_input = parsed.fresh_input.max(0);
            let cache_read = parsed.cache_read.max(0);
            let output = parsed.output.max(0);
            let reasoning = parsed.reasoning.max(0);
            let total = fresh_input
                .saturating_add(cache_read)
                .saturating_add(output);
            let entry_id = format!("antigravity:{conv_id}:{idx}");
            rows.push(NewExternalUsageRow {
                entry_id: entry_id.clone(),
                semantic_id: entry_id,
                has_entry_id: true,
                source: "antigravity".into(),
                provider_label: "session_log".into(),
                session_id: Some(conv_id.clone()),
                model_id,
                raw_model_id: raw_model.to_owned(),
                pricing_model,
                reasoning_effort,
                status: "completed".into(),
                created_at_ms: parsed.started_ms.unwrap_or(modified_ms),
                ttfb_ms: gen_ttfb.or(parsed.ttfb_ms),
                duration_ms: gen_duration.or(parsed.duration_ms),
                input_token_semantics: 2,
                fresh_input_tokens: fresh_input,
                cache_read_tokens: cache_read,
                cache_write_tokens: 0,
                cache_write_1h_tokens: 0,
                output_tokens: output,
                reasoning_tokens: reasoning,
                total_tokens: total,
                service_tier: None,
                pricing_tier: None,
                shadowed_by_call_id: None,
                source_file: path_str.clone(),
            });
        }
        let deferred = defer_from_idx.is_some();
        for fidx in foreign_indices {
            if defer_from_idx.is_none_or(|d| fidx < d) {
                final_max_idx = final_max_idx.max(fidx);
            }
        }
        // 若首个待处理步骤就因未完成或缺失 gen_metadata 被延后，保留旧游标与旧指纹留待下一轮重试。
        if deferred && rows.is_empty() && final_max_idx == last_idx && !needs_reparse {
            continue;
        }
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "antigravity".into(),
            last_modified_ms: modified_ms,
            last_file_size: file_size,
            last_line_offset: final_max_idx,
            last_byte_offset: None,
            last_tail_fingerprint: if deferred { None } else { Some(bundle_sig) },
            parser_state_json: Some(format_cursor_state(final_max_idx)),
            last_synced_at_ms: now_ms(),
        };
        pending_rows += rows.len();
        stats.scanned_files += 1;
        pending.push(FileUsageBatch {
            source_file: path_str,
            replace_file: needs_reparse && !rows.is_empty(),
            rows,
            cursor,
        });
        if pending.len() >= ANTIGRAVITY_BATCH_FILES || pending_rows >= ANTIGRAVITY_BATCH_ROWS {
            let written = store.commit_external_usage_files(&pending).await?;
            stats.inserted += written.inserted;
            stats.dedup_skipped += written.dedup_skipped;
            stats.shadowed += written.shadowed;
            pending.clear();
            pending_rows = 0;
        }
    }
    if !pending.is_empty() {
        let written = store.commit_external_usage_files(&pending).await?;
        stats.inserted += written.inserted;
        stats.dedup_skipped += written.dedup_skipped;
        stats.shadowed += written.shadowed;
    }
    Ok(stats)
}

struct ParsedStep {
    started_ms: Option<i64>,
    ttfb_ms: Option<i64>,
    duration_ms: Option<i64>,
    fresh_input: i64,
    output: i64,
    cache_read: i64,
    reasoning: i64,
    gen_idx: Option<i64>,
    source_session: Option<String>,
}

/// 判定某步骤是否仍处于等待 `status = 3` 或 `gen_metadata` 落盘的宽限期内。
fn is_within_metadata_grace(now_ms: i64, step_ts_ms: i64) -> bool {
    now_ms.saturating_sub(step_ts_ms) <= ANTIGRAVITY_METADATA_GRACE_MS
}

/// 判定某步骤是否来自其他会话的克隆副本（对齐 CC Switch `native_models.rs`）。
fn is_foreign_step(session: &str, source_session: &str) -> bool {
    uuid::Uuid::parse_str(source_session)
        .ok()
        .is_some_and(|origin| uuid::Uuid::parse_str(session).ok() != Some(origin))
}

fn decode_step_metadata(buf: &[u8]) -> Option<ParsedStep> {
    let mut started_ms = None;
    let mut first_token_ms = None;
    let mut completed_ms = None;
    let mut fresh_input = 0i64;
    let mut output = 0i64;
    let mut cache_read = 0i64;
    let mut reasoning = 0i64;
    let mut has_usage = false;
    let mut gen_idx = None;
    let mut source_session = None;

    for (fn_no, val) in iter_fields(buf) {
        if let FieldVal::Bytes(sub) = val {
            match fn_no {
                1 => started_ms = decode_timestamp_ms(sub),
                6 => first_token_ms = decode_timestamp_ms(sub),
                7 | 8 if completed_ms.is_none() => completed_ms = decode_timestamp_ms(sub),
                9 => {
                    has_usage = true;
                    for (ufn, uval) in iter_fields(sub) {
                        if let FieldVal::Varint(v) = uval {
                            match ufn {
                                2 => fresh_input = v as i64,
                                3 => output = v as i64,
                                5 => cache_read = v as i64,
                                9 => reasoning = v as i64,
                                _ => {}
                            }
                        }
                    }
                }
                20 => {
                    // Protobuf 在 varint 值为 0 时省略字段 3，存在消息体 20 即默认关联 gen_idx = 0；
                    // 字段 4 为外源会话 UUID，若与当前会话不同则判定为克隆步骤并过滤。
                    let mut idx_val = 0i64;
                    for (rfn, rval) in iter_fields(sub) {
                        match (rfn, rval) {
                            (3, FieldVal::Varint(v)) => idx_val = v as i64,
                            (4, FieldVal::Bytes(bytes)) => {
                                if let Ok(s) = std::str::from_utf8(bytes) {
                                    let trimmed = s.trim();
                                    if !trimmed.is_empty() {
                                        source_session = Some(trimmed.to_owned());
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                    gen_idx = Some(idx_val);
                }
                _ => {}
            }
        }
    }
    if !has_usage {
        return None;
    }
    let ttfb_ms = match (started_ms, first_token_ms) {
        (Some(s), Some(f)) if f >= s => Some(f - s),
        _ => None,
    };
    let duration_ms = match (started_ms, completed_ms) {
        (Some(s), Some(c)) if c >= s => Some(c - s),
        _ => None,
    };
    Some(ParsedStep {
        started_ms,
        ttfb_ms,
        duration_ms,
        fresh_input,
        output,
        cache_read,
        reasoning,
        gen_idx,
        source_session,
    })
}

struct DecodedGenMetadata {
    model: Option<String>,
    effort: Option<String>,
    ttfb_ms: Option<i64>,
    duration_ms: Option<i64>,
}

/// 解析 Antigravity `gen_metadata.data`（对齐 CC Switch `native_models.rs`）：
/// - 优先读 `1.21`（带思考档位的显示名/ID，如 `Gemini Helium (XHigh)`）；
/// - 其次读 `1.19`（基础模型 ID，如 `gemini-4-hydrogen`）；
/// - 最后回退旧版 `3.28`（如 `gemini-helium-xhigh`）；
/// - 同时读 `1.11`（首字耗时 Duration）与 `1.12`（流式输出耗时 Duration）。
fn decode_gen_metadata(buf: &[u8]) -> Option<DecodedGenMetadata> {
    let mut model_1_21: Option<String> = None;
    let mut model_1_19: Option<String> = None;
    let mut model_3_28: Option<String> = None;
    let mut first_token_ms: Option<i64> = None;
    let mut streaming_ms: Option<i64> = None;

    for (fn_no, val) in iter_fields(buf) {
        if let FieldVal::Bytes(sub) = val {
            match fn_no {
                1 => {
                    for (sfn, sval) in iter_fields(sub) {
                        if let FieldVal::Bytes(bytes) = sval {
                            match sfn {
                                11 => first_token_ms = decode_duration_ms(bytes),
                                12 => streaming_ms = decode_duration_ms(bytes),
                                19 => {
                                    if let Ok(s) = std::str::from_utf8(bytes) {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            model_1_19 = Some(trimmed.to_owned());
                                        }
                                    }
                                }
                                21 => {
                                    if let Ok(s) = std::str::from_utf8(bytes) {
                                        let trimmed = s.trim();
                                        if !trimmed.is_empty() {
                                            model_1_21 = Some(trimmed.to_owned());
                                        }
                                    }
                                }
                                _ => {}
                            }
                        }
                    }
                }
                3 => {
                    for (sfn, sval) in iter_fields(sub) {
                        if sfn == 28 {
                            if let FieldVal::Bytes(bytes) = sval {
                                if let Ok(s) = std::str::from_utf8(bytes) {
                                    let trimmed = s.trim();
                                    if !trimmed.is_empty() {
                                        model_3_28 = Some(trimmed.to_owned());
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    let (model, effort) = if let Some(raw) = model_1_21.or(model_1_19).or(model_3_28) {
        let (clean, parsed_effort) = normalize_agy_model_and_effort(&raw);
        (Some(clean), parsed_effort)
    } else {
        (None, None)
    };

    let duration_ms = match (first_token_ms, streaming_ms) {
        (Some(f), Some(s)) if f >= 0 && s >= 0 => {
            let total = f.saturating_add(s);
            (total > 0).then_some(total)
        }
        _ => None,
    };

    if model.is_none() && first_token_ms.is_none() && duration_ms.is_none() {
        return None;
    }
    Some(DecodedGenMetadata {
        model,
        effort,
        ttfb_ms: first_token_ms,
        duration_ms,
    })
}

fn decode_duration_ms(buf: &[u8]) -> Option<i64> {
    let mut seconds: i64 = 0;
    let mut nanos: i64 = 0;
    let mut seen = false;
    for (fn_no, val) in iter_fields(buf) {
        if let FieldVal::Varint(v) = val {
            match fn_no {
                1 => {
                    seconds = v as i64;
                    seen = true;
                }
                2 => {
                    nanos = v as i64;
                    seen = true;
                }
                _ => {}
            }
        }
    }
    seen.then(|| {
        seconds
            .saturating_mul(1000)
            .saturating_add(nanos / 1_000_000)
    })
    .filter(|ms| *ms >= 0)
}

/// 将 Antigravity 显示名（如 `Gemini 4 Hydrogen (XHigh)`）或带后缀 ID（如 `gemini-helium-xhigh`）
/// 统一规整为干净基础模型名 + 独立思考强度，避免定价页出现大量重复变体行。
fn normalize_agy_model_and_effort(raw: &str) -> (String, Option<String>) {
    let trimmed = raw.trim();
    let mut base = trimmed;
    let mut effort: Option<String> = None;
    if let Some(open) = trimmed.rfind('(') {
        if let Some(close) = trimmed[open..].find(')') {
            let inner = trimmed[open + 1..open + close].trim().to_ascii_lowercase();
            let normalized_inner = inner.strip_prefix("tiered ").unwrap_or(&inner);
            if matches!(
                normalized_inner,
                "xhigh" | "high" | "medium" | "low" | "minimal" | "max" | "ultra"
            ) {
                effort = Some(normalized_inner.to_owned());
                base = trimmed[..open].trim();
            }
        }
    }
    let mut slug = base
        .to_ascii_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join("-");
    if effort.is_none() {
        for candidate in ["xhigh", "high", "medium", "low", "minimal", "max", "ultra"] {
            let suffix = format!("-{candidate}");
            if let Some(head) = slug.strip_suffix(&suffix) {
                if !head.is_empty() {
                    effort = Some(candidate.to_owned());
                    slug = head.to_owned();
                    break;
                }
            }
        }
    }
    // 兼容 `Gemini 4 Hydrogen (Tiered High)` / `gemini-4-hydrogen-tiered` 中的冗余 `-tiered` 后缀
    if let Some(head) = slug.strip_suffix("-tiered") {
        if !head.is_empty() {
            slug = head.to_owned();
        }
    }
    (slug, effort)
}

fn decode_timestamp_ms(buf: &[u8]) -> Option<i64> {
    let mut seconds: Option<i64> = None;
    let mut nanos: i64 = 0;
    for (fn_no, val) in iter_fields(buf) {
        if let FieldVal::Varint(v) = val {
            match fn_no {
                1 => seconds = i64::try_from(v).ok(),
                2 => nanos = i64::try_from(v).unwrap_or(0),
                _ => {}
            }
        }
    }
    seconds.map(|s| s.saturating_mul(1000).saturating_add(nanos / 1_000_000))
}

fn extract_effort_suffix(model: &str) -> Option<String> {
    let lower = model.trim().to_ascii_lowercase();
    for effort in ["xhigh", "high", "medium", "low", "max", "ultra"] {
        if lower.ends_with(&format!("-{effort}")) {
            return Some(effort.into());
        }
    }
    None
}

enum FieldVal<'a> {
    Varint(u64),
    Bytes(&'a [u8]),
}

fn read_varint(buf: &[u8], i: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *i < buf.len() && shift < 64 {
        let b = buf[*i];
        *i += 1;
        val |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn iter_fields(buf: &[u8]) -> Vec<(u64, FieldVal<'_>)> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < buf.len() {
        let Some(tag) = read_varint(buf, &mut i) else {
            break;
        };
        let field_no = tag >> 3;
        let wire_type = tag & 7;
        match wire_type {
            0 => {
                let Some(v) = read_varint(buf, &mut i) else {
                    break;
                };
                out.push((field_no, FieldVal::Varint(v)));
            }
            1 => {
                let Some(end) = i.checked_add(8).filter(|&end| end <= buf.len()) else {
                    break;
                };
                i = end;
            }
            2 => {
                let Some(len) = read_varint(buf, &mut i) else {
                    break;
                };
                let Ok(len) = usize::try_from(len) else {
                    break;
                };
                let Some(end) = i.checked_add(len).filter(|&end| end <= buf.len()) else {
                    break;
                };
                out.push((field_no, FieldVal::Bytes(&buf[i..end])));
                i = end;
            }
            5 => {
                let Some(end) = i.checked_add(4).filter(|&end| end <= buf.len()) else {
                    break;
                };
                i = end;
            }
            _ => break,
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let mut b = (v & 0x7f) as u8;
            v >>= 7;
            if v != 0 {
                b |= 0x80;
            }
            out.push(b);
            if v == 0 {
                break;
            }
        }
    }

    fn enc_field_varint(fn_no: u64, v: u64, out: &mut Vec<u8>) {
        enc_varint(fn_no << 3, out);
        enc_varint(v, out);
    }

    fn enc_field_bytes(fn_no: u64, bytes: &[u8], out: &mut Vec<u8>) {
        enc_varint((fn_no << 3) | 2, out);
        enc_varint(bytes.len() as u64, out);
        out.extend_from_slice(bytes);
    }

    fn enc_ts(secs: u64, nanos: u64) -> Vec<u8> {
        let mut buf = Vec::new();
        enc_field_varint(1, secs, &mut buf);
        enc_field_varint(2, nanos, &mut buf);
        buf
    }

    #[test]
    fn decodes_antigravity_step_and_gen_model_protobuf() {
        let mut usage = Vec::new();
        enc_field_varint(2, 2_536, &mut usage);
        enc_field_varint(3, 349, &mut usage);
        enc_field_varint(5, 293_000, &mut usage);
        enc_field_varint(9, 120, &mut usage);

        let mut gen_ref = Vec::new();
        enc_field_varint(3, 7, &mut gen_ref);

        let mut meta = Vec::new();
        enc_field_bytes(1, &enc_ts(1_700_000_000, 0), &mut meta);
        enc_field_bytes(6, &enc_ts(1_700_000_001, 500_000_000), &mut meta);
        enc_field_bytes(7, &enc_ts(1_700_000_004, 250_000_000), &mut meta);
        enc_field_bytes(9, &usage, &mut meta);
        enc_field_bytes(20, &gen_ref, &mut meta);

        let step = decode_step_metadata(&meta).unwrap();
        assert_eq!(step.started_ms, Some(1_700_000_000_000));
        assert_eq!(step.ttfb_ms, Some(1_500));
        assert_eq!(step.duration_ms, Some(4_250));
        assert_eq!(step.fresh_input, 2_536);
        assert_eq!(step.output, 349);
        assert_eq!(step.cache_read, 293_000);
        assert_eq!(step.reasoning, 120);
        assert_eq!(step.gen_idx, Some(7));

        let mut inner = Vec::new();
        enc_field_bytes(28, b"gemini-helium-xhigh", &mut inner);
        let mut gen_data = Vec::new();
        enc_field_bytes(3, &inner, &mut gen_data);
        let decoded = decode_gen_metadata(&gen_data).unwrap();
        assert_eq!(decoded.model.as_deref(), Some("gemini-helium"));
        assert_eq!(decoded.effort.as_deref(), Some("xhigh"));

        // 验证 1.21（带括号思考档位）+ 1.11/1.12 精确耗时 + 省略 tag 3 的 gen_idx = 0
        let mut resp = Vec::new();
        enc_field_bytes(11, &enc_ts(1, 200_000_000), &mut resp);
        enc_field_bytes(12, &enc_ts(2, 300_000_000), &mut resp);
        enc_field_bytes(19, b"gemini-4-hydrogen", &mut resp);
        enc_field_bytes(21, b"Gemini 4 Hydrogen (XHigh)", &mut resp);
        let mut gen_modern = Vec::new();
        enc_field_bytes(1, &resp, &mut gen_modern);
        let decoded_modern = decode_gen_metadata(&gen_modern).unwrap();
        assert_eq!(decoded_modern.model.as_deref(), Some("gemini-4-hydrogen"));
        assert_eq!(decoded_modern.effort.as_deref(), Some("xhigh"));
        assert_eq!(decoded_modern.ttfb_ms, Some(1_200));
        assert_eq!(decoded_modern.duration_ms, Some(3_500));

        let mut meta_zero_gen = Vec::new();
        enc_field_bytes(9, &usage, &mut meta_zero_gen);
        enc_field_bytes(20, &[], &mut meta_zero_gen);
        assert_eq!(
            decode_step_metadata(&meta_zero_gen).unwrap().gen_idx,
            Some(0)
        );
        // 验证 field 20 tag 4（source_session）解码与外源克隆步骤判定
        let origin_uuid = "11111111-2222-3333-4444-555555555555";
        let current_uuid = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let mut gen_ref_foreign = Vec::new();
        enc_field_varint(3, 5, &mut gen_ref_foreign);
        enc_field_bytes(4, origin_uuid.as_bytes(), &mut gen_ref_foreign);
        let mut meta_foreign = Vec::new();
        enc_field_bytes(9, &usage, &mut meta_foreign);
        enc_field_bytes(20, &gen_ref_foreign, &mut meta_foreign);
        let decoded_foreign = decode_step_metadata(&meta_foreign).unwrap();
        assert_eq!(decoded_foreign.gen_idx, Some(5));
        assert_eq!(decoded_foreign.source_session.as_deref(), Some(origin_uuid));
        assert!(is_foreign_step(current_uuid, origin_uuid));
        assert!(!is_foreign_step(origin_uuid, origin_uuid));
        assert!(!is_foreign_step(current_uuid, "not-a-uuid"));
        assert_eq!(parse_cursor_state(None), (-1, false));
        assert_eq!(parse_cursor_state(Some("2966")), (-1, true));
        assert_eq!(parse_cursor_state(Some("ag-v2:2966")), (2966, false));
        assert_eq!(format_cursor_state(42), "ag-v2:42");
        assert!(is_within_metadata_grace(10_000_000, 10_000_000 - 30_000));
        assert!(is_within_metadata_grace(
            10_000_000,
            10_000_000 - ANTIGRAVITY_METADATA_GRACE_MS
        ));
        assert!(!is_within_metadata_grace(
            10_000_000,
            10_000_000 - ANTIGRAVITY_METADATA_GRACE_MS - 1
        ));
    }

    #[test]
    fn corrupt_protobuf_huge_length_does_not_panic() {
        let mut buf = Vec::new();
        buf.push((1 << 3) | 2); // field 1, length-delimited
        enc_varint(u64::MAX, &mut buf);
        buf.extend_from_slice(&[1, 2, 3]);
        assert!(iter_fields(&buf).is_empty());
    }
}
