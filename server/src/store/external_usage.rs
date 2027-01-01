//! 外部 Agent 会话日志的原子落库、增量游标、语义去重、小时桶预聚合与统一分页查询。

use std::collections::{BTreeMap, HashMap, HashSet};

use sqlx::{QueryBuilder, Row, Sqlite};

use crate::{
    model::{CallClient, LlmCallSummary, ModelTokenUsage, OverviewMetrics, TokenUsageBucket},
    Result,
};

use super::Store;

pub const HOUR_MS: i64 = 3_600_000;
const SHADOW_WINDOW_MS: i64 = 60_000;
/// 预取候选 BYOK 调用时的最大回溯窗口（10 分钟），兜住长流式/慢首字请求的结束时间偏移。
const SHADOW_LOOKBACK_MS: i64 = 600_000;

#[derive(Clone, Debug)]
pub struct NewExternalUsageRow {
    pub entry_id: String,
    pub semantic_id: String,
    pub has_entry_id: bool,
    pub source: String,
    pub provider_label: String,
    pub session_id: Option<String>,
    pub model_id: String,
    pub raw_model_id: String,
    pub pricing_model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub status: String,
    pub created_at_ms: i64,
    pub ttfb_ms: Option<i64>,
    pub duration_ms: Option<i64>,
    pub input_token_semantics: i64,
    pub fresh_input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub cache_write_1h_tokens: i64,
    pub output_tokens: i64,
    pub reasoning_tokens: i64,
    pub total_tokens: i64,
    pub service_tier: Option<String>,
    pub pricing_tier: Option<String>,
    pub shadowed_by_call_id: Option<String>,
    pub source_file: String,
}

#[derive(Clone, Debug)]
pub struct ExternalSyncCursor {
    pub file_path: String,
    pub source: String,
    pub last_modified_ms: i64,
    pub last_file_size: i64,
    pub last_line_offset: i64,
    pub last_byte_offset: Option<i64>,
    pub last_tail_fingerprint: Option<i64>,
    pub parser_state_json: Option<String>,
    pub last_synced_at_ms: i64,
}

#[derive(Clone, Debug)]
pub struct FileUsageBatch {
    pub source_file: String,
    pub replace_file: bool,
    pub rows: Vec<NewExternalUsageRow>,
    pub cursor: ExternalSyncCursor,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct WriteUsageStats {
    pub inserted: usize,
    pub dedup_skipped: usize,
    pub shadowed: usize,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ExternalSourceCount {
    pub source: String,
    pub calls: i64,
    pub shadowed_calls: i64,
    pub files: i64,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ExternalStorageStats {
    pub rows: i64,
    pub shadowed_rows: i64,
    pub files: i64,
    pub dedup_rows: i64,
    pub rollup_rows: i64,
    pub estimated_bytes: i64,
}

#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct ExternalOverviewTotals {
    pub calls: i64,
    pub successful_calls: i64,
    pub failed_calls: i64,
    pub fresh_input_tokens: i64,
    pub cache_read_tokens: i64,
    pub cache_write_tokens: i64,
    pub output_tokens: i64,
}

impl ExternalOverviewTotals {
    pub fn into_metrics(self) -> OverviewMetrics {
        let prompt_tokens = self
            .fresh_input_tokens
            .saturating_add(self.cache_read_tokens)
            .saturating_add(self.cache_write_tokens);
        OverviewMetrics {
            llm_calls: self.calls,
            successful_calls: self.successful_calls,
            failed_calls: self.failed_calls,
            token_usage: prompt_tokens.saturating_add(self.output_tokens),
            prompt_tokens,
            input_tokens: self.fresh_input_tokens,
            cache_read_tokens: self.cache_read_tokens,
            cache_write_tokens: self.cache_write_tokens,
            output_tokens: self.output_tokens,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct UnifiedCallFilter {
    pub page: i64,
    pub page_size: i64,
    pub source: Option<String>,
    pub route: Option<String>,
    pub model: Option<String>,
    pub status: Option<String>,
    pub query: Option<String>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub include_external: bool,
    pub enabled_external_sources: Vec<String>,
}

#[derive(Clone, Debug)]
enum SqlBind {
    Text(String),
    Int(i64),
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct UnifiedCallSummaryRow {
    #[serde(flatten)]
    pub call: LlmCallSummary,
    pub call_kind: String,
    pub pricing_model: Option<String>,
    pub input_token_semantics: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricing_tier: Option<String>,
    #[serde(default, skip_serializing_if = "is_zero_i64")]
    pub cache_write_1h_tokens: i64,
}

fn is_zero_i64(value: &i64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct UnifiedCallPage {
    pub items: Vec<UnifiedCallSummaryRow>,
    pub total: i64,
    pub page: i64,
    pub page_size: i64,
}

#[derive(Clone, Copy, Debug, Default)]
struct RollupDelta {
    calls: i64,
    failed_calls: i64,
    fresh_input_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    cache_write_1h_tokens: i64,
    output_tokens: i64,
}

impl RollupDelta {
    fn is_zero(&self) -> bool {
        self.calls == 0
            && self.failed_calls == 0
            && self.fresh_input_tokens == 0
            && self.cache_read_tokens == 0
            && self.cache_write_tokens == 0
            && self.cache_write_1h_tokens == 0
            && self.output_tokens == 0
    }
}

pub fn hour_bucket_ms(ts_ms: i64) -> i64 {
    ts_ms.div_euclid(HOUR_MS) * HOUR_MS
}

impl Store {
    pub async fn external_sync_cursor(
        &self,
        file_path: &str,
    ) -> Result<Option<ExternalSyncCursor>> {
        let row = sqlx::query(
            "SELECT file_path, source, last_modified_ms, last_file_size, last_line_offset, \
             last_byte_offset, last_tail_fingerprint, parser_state_json, last_synced_at_ms \
             FROM session_log_sync WHERE file_path = ?",
        )
        .bind(file_path)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(ExternalSyncCursor {
            file_path: row.try_get("file_path")?,
            source: row.try_get("source")?,
            last_modified_ms: row.try_get("last_modified_ms")?,
            last_file_size: row.try_get("last_file_size")?,
            last_line_offset: row.try_get("last_line_offset")?,
            last_byte_offset: row.try_get("last_byte_offset")?,
            last_tail_fingerprint: row.try_get("last_tail_fingerprint")?,
            parser_state_json: row.try_get("parser_state_json")?,
            last_synced_at_ms: row.try_get("last_synced_at_ms")?,
        }))
    }

    /// 一次性预取某个来源的全部同步游标快照，避免逐文件单行查询 SQLite。
    pub async fn external_sync_cursors_for_source(
        &self,
        source: &str,
    ) -> Result<HashMap<String, ExternalSyncCursor>> {
        let rows = sqlx::query(
            "SELECT file_path, source, last_modified_ms, last_file_size, last_line_offset, \
             last_byte_offset, last_tail_fingerprint, parser_state_json, last_synced_at_ms \
             FROM session_log_sync WHERE source = ?",
        )
        .bind(source)
        .fetch_all(&self.pool)
        .await?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in rows {
            let file_path: String = row.try_get("file_path")?;
            map.insert(
                file_path.clone(),
                ExternalSyncCursor {
                    file_path,
                    source: row.try_get("source")?,
                    last_modified_ms: row.try_get("last_modified_ms")?,
                    last_file_size: row.try_get("last_file_size")?,
                    last_line_offset: row.try_get("last_line_offset")?,
                    last_byte_offset: row.try_get("last_byte_offset")?,
                    last_tail_fingerprint: row.try_get("last_tail_fingerprint")?,
                    parser_state_json: row.try_get("parser_state_json")?,
                    last_synced_at_ms: row.try_get("last_synced_at_ms")?,
                },
            );
        }
        Ok(map)
    }

    pub async fn save_external_sync_cursor(&self, cursor: &ExternalSyncCursor) -> Result<()> {
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO session_log_sync(\
                file_path, source, last_modified_ms, last_file_size, last_line_offset, \
                last_byte_offset, last_tail_fingerprint, parser_state_json, last_synced_at_ms\
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(file_path) DO UPDATE SET \
                source = excluded.source, \
                last_modified_ms = excluded.last_modified_ms, \
                last_file_size = excluded.last_file_size, \
                last_line_offset = excluded.last_line_offset, \
                last_byte_offset = excluded.last_byte_offset, \
                last_tail_fingerprint = excluded.last_tail_fingerprint, \
                parser_state_json = excluded.parser_state_json, \
                last_synced_at_ms = excluded.last_synced_at_ms",
        )
        .bind(&cursor.file_path)
        .bind(&cursor.source)
        .bind(cursor.last_modified_ms)
        .bind(cursor.last_file_size)
        .bind(cursor.last_line_offset)
        .bind(cursor.last_byte_offset)
        .bind(cursor.last_tail_fingerprint)
        .bind(&cursor.parser_state_json)
        .bind(cursor.last_synced_at_ms)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// 原子提交单个文件的外部日志增量或全量替换（`replace_file = true` 时先清旧行并回减小时桶）。
    pub async fn commit_external_usage_batch(
        &self,
        source_file: &str,
        replace_file: bool,
        rows: &[NewExternalUsageRow],
        cursor: &ExternalSyncCursor,
    ) -> Result<WriteUsageStats> {
        let batch = FileUsageBatch {
            source_file: source_file.to_owned(),
            replace_file,
            rows: rows.to_vec(),
            cursor: cursor.clone(),
        };
        self.commit_external_usage_files(&[batch]).await
    }

    /// 在单个 `BEGIN IMMEDIATE` 事务内批量提交多个文件的日志与游标，
    /// 采用批内去重、分块 `IN` 预查询与多行批量 `INSERT`，大幅降低往返与刷盘次数。
    pub async fn commit_external_usage_files(
        &self,
        batches: &[FileUsageBatch],
    ) -> Result<WriteUsageStats> {
        if batches.is_empty() {
            return Ok(WriteUsageStats::default());
        }
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let mut deltas = BTreeMap::<(i64, String, String, String), RollupDelta>::new();
        let mut stats = WriteUsageStats::default();
        let mut deleted_any = false;
        // `external_usage_logs` 主键仅为 `entry_id`，批内去重集合与已消影 `call_id` 集合必须跨批次共享。
        let mut batch_entries = HashSet::<&str>::new();
        let mut batch_semantics = HashSet::<(&str, &str, i64)>::new();
        let mut used_shadow_calls = HashSet::<String>::new();

        for batch in batches {
            if batch.replace_file {
                let existing = sqlx::query(
                    "SELECT entry_id, source, model_id, pricing_tier, status, created_at_ms, \
                     fresh_input_tokens, cache_read_tokens, cache_write_tokens, \
                     cache_write_1h_tokens, output_tokens, shadowed_by_call_id \
                     FROM external_usage_logs WHERE source_file = ?",
                )
                .bind(&batch.source_file)
                .fetch_all(&mut *tx)
                .await?;
                if !existing.is_empty() {
                    deleted_any = true;
                }
                for old in existing {
                    let entry_id: String = old.try_get("entry_id")?;
                    let source: String = old.try_get("source")?;
                    let shadowed: Option<String> = old.try_get("shadowed_by_call_id")?;
                    batch_entries.remove(entry_id.as_str());
                    if shadowed.is_none() {
                        let key = (
                            hour_bucket_ms(old.try_get("created_at_ms")?),
                            source.clone(),
                            old.try_get::<String, _>("model_id")?,
                            old.try_get::<Option<String>, _>("pricing_tier")?
                                .unwrap_or_default(),
                        );
                        let delta = deltas.entry(key).or_default();
                        delta.calls -= 1;
                        if old.try_get::<String, _>("status")? != "completed" {
                            delta.failed_calls -= 1;
                        }
                        delta.fresh_input_tokens -= old.try_get::<i64, _>("fresh_input_tokens")?;
                        delta.cache_read_tokens -= old.try_get::<i64, _>("cache_read_tokens")?;
                        delta.cache_write_tokens -= old.try_get::<i64, _>("cache_write_tokens")?;
                        delta.cache_write_1h_tokens -=
                            old.try_get::<i64, _>("cache_write_1h_tokens")?;
                        delta.output_tokens -= old.try_get::<i64, _>("output_tokens")?;
                    }
                    sqlx::query(
                        "DELETE FROM session_usage_dedup WHERE source = ? AND entry_id = ?",
                    )
                    .bind(&source)
                    .bind(&entry_id)
                    .execute(&mut *tx)
                    .await?;
                }
                sqlx::query("DELETE FROM external_usage_logs WHERE source_file = ?")
                    .bind(&batch.source_file)
                    .execute(&mut *tx)
                    .await?;
            }

            if !batch.rows.is_empty() {
                let (existing_entries, existing_semantics) =
                    prefetch_existing_dedup(&mut tx, &batch.rows).await?;
                let shadow_index = prefetch_shadow_candidates(&mut tx, &batch.rows).await?;
                let mut to_insert = Vec::<(&NewExternalUsageRow, Option<String>, i64, i64)>::new();

                for row in &batch.rows {
                    let has_entry = i64::from(row.has_entry_id);
                    if existing_entries.contains(&(row.source.clone(), row.entry_id.clone())) {
                        // 对流式多快照来源（Claude Code / Qoder CLI），允许跨批次以更大的终态快照原地升级并修正小时桶差值。
                        if matches!(row.source.as_str(), "claude_code" | "qoder_cli")
                            && try_upgrade_streaming_snapshot(&mut tx, row, &mut deltas).await?
                        {
                            stats.inserted += 1;
                            continue;
                        }
                        stats.dedup_skipped += 1;
                        continue;
                    }
                    if !batch_entries.insert(row.entry_id.as_str()) {
                        stats.dedup_skipped += 1;
                        continue;
                    }
                    if existing_semantics.contains(&(
                        row.source.clone(),
                        row.semantic_id.clone(),
                        has_entry,
                    )) || !batch_semantics.insert((&row.source, &row.semantic_id, has_entry))
                    {
                        stats.dedup_skipped += 1;
                        continue;
                    }

                    let shadowed_by = match &row.shadowed_by_call_id {
                        Some(call_id) => Some(call_id.clone()),
                        None => {
                            match_shadowing_byok_call(&shadow_index, row, &mut used_shadow_calls)
                        }
                    };
                    let cache_write = row.cache_write_tokens.max(0);
                    let cache_write_1h = row.cache_write_1h_tokens.clamp(0, cache_write);
                    to_insert.push((row, shadowed_by, cache_write, cache_write_1h));
                }

                // 批量写入 external_usage_logs 并通过 RETURNING 仅收集真正落库的行，杜绝忽略写入后产生鬼账。
                let mut inserted_ids = HashSet::<String>::with_capacity(to_insert.len());
                for chunk in to_insert.chunks(30) {
                    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
                        "INSERT OR IGNORE INTO external_usage_logs(\
                            entry_id, source, provider_label, session_id, model_id, raw_model_id, \
                            pricing_model, reasoning_effort, status, created_at_ms, ttfb_ms, duration_ms, \
                            input_token_semantics, fresh_input_tokens, cache_read_tokens, \
                            cache_write_tokens, cache_write_1h_tokens, output_tokens, reasoning_tokens, \
                            total_tokens, service_tier, pricing_tier, shadowed_by_call_id, source_file\
                         ) ",
                    );
                    qb.push_values(
                        chunk,
                        |mut b, (row, shadowed_by, cache_write, cache_write_1h)| {
                            b.push_bind(&row.entry_id)
                                .push_bind(&row.source)
                                .push_bind(&row.provider_label)
                                .push_bind(&row.session_id)
                                .push_bind(&row.model_id)
                                .push_bind(&row.raw_model_id)
                                .push_bind(&row.pricing_model)
                                .push_bind(&row.reasoning_effort)
                                .push_bind(&row.status)
                                .push_bind(row.created_at_ms)
                                .push_bind(row.ttfb_ms)
                                .push_bind(row.duration_ms)
                                .push_bind(row.input_token_semantics)
                                .push_bind(row.fresh_input_tokens.max(0))
                                .push_bind(row.cache_read_tokens.max(0))
                                .push_bind(*cache_write)
                                .push_bind(*cache_write_1h)
                                .push_bind(row.output_tokens.max(0))
                                .push_bind(row.reasoning_tokens.max(0))
                                .push_bind(row.total_tokens.max(0))
                                .push_bind(&row.service_tier)
                                .push_bind(&row.pricing_tier)
                                .push_bind(shadowed_by)
                                .push_bind(&row.source_file);
                        },
                    );
                    qb.push(" RETURNING entry_id");
                    for entry_id in qb
                        .build_query_scalar::<String>()
                        .fetch_all(&mut *tx)
                        .await?
                    {
                        inserted_ids.insert(entry_id);
                    }
                }

                let attempted = to_insert.len();
                let actually_inserted: Vec<_> = to_insert
                    .into_iter()
                    .filter(|(row, _, _, _)| inserted_ids.contains(&row.entry_id))
                    .collect();
                stats.dedup_skipped += attempted.saturating_sub(actually_inserted.len());

                // 批量写入 session_usage_dedup（每批 200 行 × 4 列 = 800 绑定参数）。
                for chunk in actually_inserted.chunks(200) {
                    let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
                        "INSERT OR IGNORE INTO session_usage_dedup(source, entry_id, semantic_id, has_entry_id) ",
                    );
                    qb.push_values(chunk, |mut b, (row, _, _, _)| {
                        b.push_bind(&row.source)
                            .push_bind(&row.entry_id)
                            .push_bind(&row.semantic_id)
                            .push_bind(i64::from(row.has_entry_id));
                    });
                    qb.build().execute(&mut *tx).await?;
                }

                for (row, shadowed_by, cache_write, cache_write_1h) in actually_inserted {
                    if shadowed_by.is_some() {
                        stats.shadowed += 1;
                    } else {
                        let key = (
                            hour_bucket_ms(row.created_at_ms),
                            row.source.clone(),
                            row.model_id.clone(),
                            row.pricing_tier.clone().unwrap_or_default(),
                        );
                        let delta = deltas.entry(key).or_default();
                        delta.calls += 1;
                        if row.status != "completed" {
                            delta.failed_calls += 1;
                        }
                        delta.fresh_input_tokens += row.fresh_input_tokens.max(0);
                        delta.cache_read_tokens += row.cache_read_tokens.max(0);
                        delta.cache_write_tokens += cache_write;
                        delta.cache_write_1h_tokens += cache_write_1h;
                        delta.output_tokens += row.output_tokens.max(0);
                    }
                    stats.inserted += 1;
                }
            }

            sqlx::query(
                "INSERT INTO session_log_sync(\
                    file_path, source, last_modified_ms, last_file_size, last_line_offset, \
                    last_byte_offset, last_tail_fingerprint, parser_state_json, last_synced_at_ms\
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(file_path) DO UPDATE SET \
                    source = excluded.source, \
                    last_modified_ms = excluded.last_modified_ms, \
                    last_file_size = excluded.last_file_size, \
                    last_line_offset = excluded.last_line_offset, \
                    last_byte_offset = excluded.last_byte_offset, \
                    last_tail_fingerprint = excluded.last_tail_fingerprint, \
                    parser_state_json = excluded.parser_state_json, \
                    last_synced_at_ms = excluded.last_synced_at_ms",
            )
            .bind(&batch.cursor.file_path)
            .bind(&batch.cursor.source)
            .bind(batch.cursor.last_modified_ms)
            .bind(batch.cursor.last_file_size)
            .bind(batch.cursor.last_line_offset)
            .bind(batch.cursor.last_byte_offset)
            .bind(batch.cursor.last_tail_fingerprint)
            .bind(&batch.cursor.parser_state_json)
            .bind(batch.cursor.last_synced_at_ms)
            .execute(&mut *tx)
            .await?;
        }

        let has_nonzero_delta = deltas.values().any(|d| !d.is_zero());
        if has_nonzero_delta {
            for ((bucket_ms, source, model_id, pricing_tier), delta) in deltas {
                if delta.is_zero() {
                    continue;
                }
                sqlx::query(
                    "INSERT INTO external_usage_hourly_rollups(\
                        bucket_start_ms, source, model_id, pricing_tier, calls, failed_calls, \
                        fresh_input_tokens, cache_read_tokens, cache_write_tokens, \
                        cache_write_1h_tokens, output_tokens\
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                     ON CONFLICT(bucket_start_ms, source, model_id, pricing_tier) DO UPDATE SET \
                        calls = calls + excluded.calls, \
                        failed_calls = failed_calls + excluded.failed_calls, \
                        fresh_input_tokens = fresh_input_tokens + excluded.fresh_input_tokens, \
                        cache_read_tokens = cache_read_tokens + excluded.cache_read_tokens, \
                        cache_write_tokens = cache_write_tokens + excluded.cache_write_tokens, \
                        cache_write_1h_tokens = cache_write_1h_tokens + excluded.cache_write_1h_tokens, \
                        output_tokens = output_tokens + excluded.output_tokens",
                )
                .bind(bucket_ms)
                .bind(&source)
                .bind(&model_id)
                .bind(&pricing_tier)
                .bind(delta.calls)
                .bind(delta.failed_calls)
                .bind(delta.fresh_input_tokens)
                .bind(delta.cache_read_tokens)
                .bind(delta.cache_write_tokens)
                .bind(delta.cache_write_1h_tokens)
                .bind(delta.output_tokens)
                .execute(&mut *tx)
                .await?;
            }
            sqlx::query(
                "DELETE FROM external_usage_hourly_rollups \
                 WHERE calls <= 0 AND fresh_input_tokens <= 0 AND cache_read_tokens <= 0 \
                   AND cache_write_tokens <= 0 AND cache_write_1h_tokens <= 0 AND output_tokens <= 0",
            )
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        if stats.inserted > 0 || stats.shadowed > 0 || deleted_any {
            crate::usage_events::notify_log_recorded();
        }
        Ok(stats)
    }

    pub async fn external_source_counts(&self) -> Result<Vec<ExternalSourceCount>> {
        let mut by_source = BTreeMap::<String, ExternalSourceCount>::new();
        // 未消影计数直接走按小时聚合表（数千行，< 1ms）；消影计数走部分索引 idx_ext_usage_shadowed（仅数百行，< 1ms）。
        let unshadowed = sqlx::query(
            "SELECT source, COALESCE(SUM(calls), 0) AS calls \
             FROM external_usage_hourly_rollups GROUP BY source",
        )
        .fetch_all(&self.pool)
        .await?;
        for row in unshadowed {
            let source: String = row.try_get("source")?;
            let calls: i64 = row.try_get("calls")?;
            by_source
                .entry(source.clone())
                .or_insert_with(|| ExternalSourceCount {
                    source,
                    ..Default::default()
                })
                .calls = calls;
        }
        let shadowed = sqlx::query(
            "SELECT source, COUNT(*) AS shadowed \
             FROM external_usage_logs WHERE shadowed_by_call_id IS NOT NULL GROUP BY source",
        )
        .fetch_all(&self.pool)
        .await?;
        for row in shadowed {
            let source: String = row.try_get("source")?;
            let count: i64 = row.try_get("shadowed")?;
            by_source
                .entry(source.clone())
                .or_insert_with(|| ExternalSourceCount {
                    source,
                    ..Default::default()
                })
                .shadowed_calls = count;
        }
        let files =
            sqlx::query("SELECT source, COUNT(*) AS cnt FROM session_log_sync GROUP BY source")
                .fetch_all(&self.pool)
                .await?;
        for row in files {
            let source: String = row.try_get("source")?;
            let count: i64 = row.try_get("cnt")?;
            by_source
                .entry(source.clone())
                .or_insert_with(|| ExternalSourceCount {
                    source,
                    ..Default::default()
                })
                .files = count;
        }
        Ok(by_source.into_values().collect())
    }

    pub async fn external_storage_stats(&self) -> Result<ExternalStorageStats> {
        let row = sqlx::query(
            "SELECT \
             (SELECT COUNT(*) FROM external_usage_logs WHERE shadowed_by_call_id IS NULL) AS rows, \
             (SELECT COUNT(*) FROM external_usage_logs WHERE shadowed_by_call_id IS NOT NULL) AS shadowed_rows, \
             (SELECT COUNT(*) FROM session_log_sync) AS files, \
             (SELECT COUNT(*) FROM session_usage_dedup) AS dedup_rows, \
             (SELECT COUNT(*) FROM external_usage_hourly_rollups) AS rollup_rows",
        )
        .fetch_one(&self.pool)
        .await?;
        let rows: i64 = row.try_get("rows")?;
        let shadowed_rows: i64 = row.try_get("shadowed_rows")?;
        let files: i64 = row.try_get("files")?;
        let dedup_rows: i64 = row.try_get("dedup_rows")?;
        let rollup_rows: i64 = row.try_get("rollup_rows")?;
        let estimated_bytes =
            (rows + shadowed_rows) * 320 + dedup_rows * 120 + rollup_rows * 120 + files * 200;
        Ok(ExternalStorageStats {
            rows,
            shadowed_rows,
            files,
            dedup_rows,
            rollup_rows,
            estimated_bytes,
        })
    }

    /// 返回外部会话日志中已观测到的 `(model_id, source, calls)` 分布。
    /// 直接读取按小时聚合的 `external_usage_hourly_rollups`（仅数千行），与未消影明细表口径一致，避免全表扫 17 万+ 行。
    pub async fn external_observed_models(&self) -> Result<Vec<(String, String, i64)>> {
        let rows = sqlx::query(
            "SELECT model_id, source, SUM(calls) AS calls \
             FROM external_usage_hourly_rollups \
             WHERE TRIM(model_id) != '' AND calls > 0 \
             GROUP BY model_id, source \
             ORDER BY calls DESC",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            out.push((
                row.try_get("model_id")?,
                row.try_get("source")?,
                row.try_get("calls")?,
            ));
        }
        Ok(out)
    }

    /// 清理外部同步记录。`reset_cursors = false` 时仅清空明细与聚合，保留去重/游标防止自动重新导回；
    /// `reset_cursors = true` 时连同游标与去重一并清空，便于重新全量扫描。
    pub async fn clear_external_usage(&self, reset_cursors: bool) -> Result<()> {
        let _write = self.writes.lock().await;
        let mut tx = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM external_usage_logs")
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM external_usage_hourly_rollups")
            .execute(&mut *tx)
            .await?;
        if reset_cursors {
            sqlx::query("DELETE FROM session_usage_dedup")
                .execute(&mut *tx)
                .await?;
            sqlx::query("DELETE FROM session_log_sync")
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        crate::usage_events::notify_log_recorded();
        Ok(())
    }

    /// 查询外部会话日志在指定时间范围与来源集合内的合计与分桶。
    pub async fn external_overview_data(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        sources: &[String],
        bucket_ms: i64,
    ) -> Result<(ExternalOverviewTotals, BTreeMap<i64, TokenUsageBucket>)> {
        self.external_overview_data_tz(start_ms, end_ms, sources, bucket_ms, 0)
            .await
    }

    pub async fn external_overview_data_tz(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        sources: &[String],
        bucket_ms: i64,
        tz_offset_ms: i64,
    ) -> Result<(ExternalOverviewTotals, BTreeMap<i64, TokenUsageBucket>)> {
        if sources.is_empty() {
            return Ok((ExternalOverviewTotals::default(), BTreeMap::new()));
        }
        let bucket_ms = bucket_ms.max(60_000);
        let clamped_tz = tz_offset_ms.clamp(-14 * HOUR_MS, 14 * HOUR_MS);
        let effective_tz = if bucket_ms >= 24 * HOUR_MS {
            clamped_tz
        } else {
            0
        };
        let placeholders = std::iter::repeat_n("?", sources.len())
            .collect::<Vec<_>>()
            .join(", ");
        // 小于 1 小时、非整小时步长或非整小时时区偏移必须全量回源明细表；
        // 整小时及以上仅首/尾不足 1 小时的零头走明细表索引，中间整小时段直接命中小时汇总表，既保持 100% 精确又快 ~65 倍。
        let force_raw =
            bucket_ms < HOUR_MS || bucket_ms % HOUR_MS != 0 || effective_tz % HOUR_MS != 0;
        let build_logs_sql = |has_start: bool, has_end: bool| {
            let mut conds = vec![
                format!("source IN ({placeholders})"),
                "shadowed_by_call_id IS NULL".to_owned(),
            ];
            if has_start {
                conds.push("created_at_ms >= ?".into());
            }
            if has_end {
                conds.push("created_at_ms < ?".into());
            }
            format!(
                "SELECT \
                    (((created_at_ms + {effective_tz}) / {bucket_ms}) * {bucket_ms} - {effective_tz}) AS target_bucket, \
                    source, model_id, COALESCE(pricing_tier, '') AS pricing_tier, \
                    COUNT(*) AS calls, \
                    COALESCE(SUM(status != 'completed'), 0) AS failed_calls, \
                    COALESCE(SUM(fresh_input_tokens), 0) AS fresh_input_tokens, \
                    COALESCE(SUM(cache_read_tokens), 0) AS cache_read_tokens, \
                    COALESCE(SUM(cache_write_tokens), 0) AS cache_write_tokens, \
                    COALESCE(SUM(cache_write_1h_tokens), 0) AS cache_write_1h_tokens, \
                    COALESCE(SUM(output_tokens), 0) AS output_tokens \
                 FROM external_usage_logs \
                 WHERE {} \
                 GROUP BY target_bucket, source, model_id, COALESCE(pricing_tier, '')",
                conds.join(" AND ")
            )
        };
        let build_rollup_sql = |has_start: bool, has_end: bool| {
            let mut conds = vec![format!("source IN ({placeholders})")];
            if has_start {
                conds.push("bucket_start_ms >= ?".into());
            }
            if has_end {
                conds.push("bucket_start_ms < ?".into());
            }
            format!(
                "SELECT \
                    (((bucket_start_ms + {effective_tz}) / {bucket_ms}) * {bucket_ms} - {effective_tz}) AS target_bucket, \
                    source, model_id, pricing_tier, \
                    COALESCE(SUM(calls), 0) AS calls, \
                    COALESCE(SUM(failed_calls), 0) AS failed_calls, \
                    COALESCE(SUM(fresh_input_tokens), 0) AS fresh_input_tokens, \
                    COALESCE(SUM(cache_read_tokens), 0) AS cache_read_tokens, \
                    COALESCE(SUM(cache_write_tokens), 0) AS cache_write_tokens, \
                    COALESCE(SUM(cache_write_1h_tokens), 0) AS cache_write_1h_tokens, \
                    COALESCE(SUM(output_tokens), 0) AS output_tokens \
                 FROM external_usage_hourly_rollups \
                 WHERE {} \
                 GROUP BY target_bucket, source, model_id, pricing_tier",
                conds.join(" AND ")
            )
        };

        let mut branches = Vec::<(String, Option<i64>, Option<i64>)>::new();
        if force_raw {
            branches.push((
                build_logs_sql(start_ms.is_some(), end_ms.is_some()),
                start_ms,
                end_ms,
            ));
        } else {
            let aligned_start = start_ms.map(|s| {
                let rem = s.rem_euclid(HOUR_MS);
                if rem == 0 {
                    s
                } else {
                    s + (HOUR_MS - rem)
                }
            });
            let aligned_end = end_ms.map(|e| e - e.rem_euclid(HOUR_MS));
            let middle_non_empty = match (aligned_start, aligned_end) {
                (Some(s), Some(e)) => s < e,
                _ => true,
            };
            if middle_non_empty {
                if let (Some(s), Some(a_s)) = (start_ms, aligned_start) {
                    if s < a_s {
                        branches.push((build_logs_sql(true, true), Some(s), Some(a_s)));
                    }
                }
                branches.push((
                    build_rollup_sql(aligned_start.is_some(), aligned_end.is_some()),
                    aligned_start,
                    aligned_end,
                ));
                if let (Some(a_e), Some(e)) = (aligned_end, end_ms) {
                    if a_e < e {
                        branches.push((build_logs_sql(true, true), Some(a_e), Some(e)));
                    }
                }
            } else {
                branches.push((
                    build_logs_sql(start_ms.is_some(), end_ms.is_some()),
                    start_ms,
                    end_ms,
                ));
            }
        }

        let sql = if branches.len() == 1 {
            format!(
                "{} ORDER BY target_bucket, source, model_id, pricing_tier",
                branches[0].0
            )
        } else {
            let union_sql = branches
                .iter()
                .map(|(part, _, _)| part.as_str())
                .collect::<Vec<_>>()
                .join(" UNION ALL ");
            format!(
                "SELECT \
                    target_bucket, source, model_id, pricing_tier, \
                    COALESCE(SUM(calls), 0) AS calls, \
                    COALESCE(SUM(failed_calls), 0) AS failed_calls, \
                    COALESCE(SUM(fresh_input_tokens), 0) AS fresh_input_tokens, \
                    COALESCE(SUM(cache_read_tokens), 0) AS cache_read_tokens, \
                    COALESCE(SUM(cache_write_tokens), 0) AS cache_write_tokens, \
                    COALESCE(SUM(cache_write_1h_tokens), 0) AS cache_write_1h_tokens, \
                    COALESCE(SUM(output_tokens), 0) AS output_tokens \
                 FROM ({union_sql}) \
                 GROUP BY target_bucket, source, model_id, pricing_tier \
                 ORDER BY target_bucket, source, model_id, pricing_tier"
            )
        };
        let mut query = sqlx::query(&sql);
        for (_, branch_start, branch_end) in &branches {
            for source in sources {
                query = query.bind(source);
            }
            if let Some(start) = branch_start {
                query = query.bind(*start);
            }
            if let Some(end) = branch_end {
                query = query.bind(*end);
            }
        }
        let rows = query.fetch_all(&self.pool).await?;
        let mut totals = ExternalOverviewTotals::default();
        let mut buckets = BTreeMap::<i64, TokenUsageBucket>::new();
        for row in rows {
            let bucket_start_ms: i64 = row.try_get("target_bucket")?;
            let model_id: String = row.try_get("model_id")?;
            let pricing_tier_raw: String = row.try_get("pricing_tier")?;
            let pricing_tier = (!pricing_tier_raw.is_empty()).then_some(pricing_tier_raw);
            let calls: i64 = row.try_get("calls")?;
            let failed_calls: i64 = row.try_get("failed_calls")?;
            let fresh_input: i64 = row.try_get("fresh_input_tokens")?;
            let cache_read: i64 = row.try_get("cache_read_tokens")?;
            let cache_write: i64 = row.try_get("cache_write_tokens")?;
            let cache_write_1h: i64 = row.try_get("cache_write_1h_tokens")?;
            let output: i64 = row.try_get("output_tokens")?;

            totals.calls += calls;
            totals.failed_calls += failed_calls;
            totals.successful_calls += (calls - failed_calls).max(0);
            totals.fresh_input_tokens += fresh_input;
            totals.cache_read_tokens += cache_read;
            totals.cache_write_tokens += cache_write;
            totals.output_tokens += output;

            let bucket = buckets
                .entry(bucket_start_ms)
                .or_insert_with(|| TokenUsageBucket {
                    bucket_start_ms,
                    ..TokenUsageBucket::default()
                });
            bucket.input_tokens += fresh_input;
            bucket.cache_read_tokens += cache_read;
            bucket.cache_write_tokens += cache_write;
            bucket.output_tokens += output;
            if let Some(existing) = bucket.models.iter_mut().find(|entry| {
                entry.model_hash.is_none()
                    && entry.model_id == model_id
                    && entry.pricing_tier == pricing_tier
            }) {
                existing.llm_calls += calls;
                existing.input_tokens += fresh_input;
                existing.cache_read_tokens += cache_read;
                existing.cache_write_tokens += cache_write;
                existing.cache_write_1h_tokens += cache_write_1h;
                existing.output_tokens += output;
            } else {
                bucket.models.push(ModelTokenUsage {
                    model_hash: None,
                    model_id: model_id.clone(),
                    display_name: model_id,
                    llm_calls: calls,
                    input_tokens: fresh_input,
                    cache_read_tokens: cache_read,
                    cache_write_tokens: cache_write,
                    output_tokens: output,
                    pricing_tier,
                    cache_write_1h_tokens: cache_write_1h,
                });
            }
        }
        Ok((totals, buckets))
    }

    /// 跨 `llm_calls`、`cursor_run_traces` 与 `external_usage_logs` 的统一服务端分页查询。
    pub async fn unified_calls_page(&self, filter: &UnifiedCallFilter) -> Result<UnifiedCallPage> {
        let page = filter.page.max(1);
        let page_size = filter.page_size.clamp(10, 200);
        let offset = (page - 1) * page_size;
        let branch_limit = offset.saturating_add(page_size);
        let include_external =
            filter.include_external && !filter.enabled_external_sources.is_empty();

        let mut count_parts = Vec::<String>::new();
        let mut count_binds = Vec::<SqlBind>::new();
        let mut list_parts = Vec::<String>::new();
        let mut list_binds = Vec::<SqlBind>::new();

        // 1. llm_calls 分支（独立 Top-K 下推，直接命中 llm_calls_created 索引）
        let llm_route_ok = matches!(
            filter.route.as_deref(),
            None | Some("") | Some("all") | Some("byok") | Some("byok_all") | Some("official")
        );
        if llm_route_ok {
            let mut conds = vec!["1 = 1".to_owned()];
            let mut branch_binds = Vec::<SqlBind>::new();
            if let Some(start_ms) = filter.start_ms {
                conds.push("created_at_ms >= ?".into());
                branch_binds.push(SqlBind::Int(start_ms));
            }
            if let Some(end_ms) = filter.end_ms {
                conds.push("created_at_ms < ?".into());
                branch_binds.push(SqlBind::Int(end_ms));
            }
            if let Some(source) = filter
                .source
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "all")
            {
                // 外部工具来源 ID `claude_code` 对应 `llm_calls.client_source = 'claude'`。
                let llm_source = match source {
                    "claude_code" => "claude",
                    "grok_build" => "cursor",
                    other => other,
                };
                conds.push("client_source = ?".into());
                branch_binds.push(SqlBind::Text(llm_source.to_owned()));
            }
            if let Some(route) = filter.route.as_deref() {
                if route == "byok" {
                    conds.push("route = 'local_byok'".into());
                } else if route == "byok_all" {
                    conds.push("route IN ('local_byok', 'official', 'cursor_official')".into());
                } else if route == "official" {
                    conds.push("route IN ('official', 'cursor_official')".into());
                }
            }
            if let Some(model) = filter
                .model
                .as_deref()
                .filter(|m| !m.is_empty() && *m != "all")
            {
                conds.push("(model_id = ? OR model_hash = ?)".into());
                branch_binds.push(SqlBind::Text(model.to_owned()));
                branch_binds.push(SqlBind::Text(model.to_owned()));
            }
            push_status_cond(&mut conds, filter.status.as_deref());
            if let Some(q) = filter.query.as_deref().filter(|q| !q.trim().is_empty()) {
                let pat = format!("%{}%", escape_like(&q.trim().to_ascii_lowercase()));
                conds.push(
                    "(LOWER(model_id) LIKE ? ESCAPE '\\' OR LOWER(display_name) LIKE ? ESCAPE '\\' OR LOWER(call_id) LIKE ? ESCAPE '\\' OR LOWER(conversation_id) LIKE ? ESCAPE '\\')".into(),
                );
                for _ in 0..4 {
                    branch_binds.push(SqlBind::Text(pat.clone()));
                }
            }
            let where_sql = conds.join(" AND ");
            count_parts.push(format!(
                "(SELECT COUNT(*) FROM llm_calls WHERE {where_sql})"
            ));
            count_binds.extend(branch_binds.iter().cloned());
            list_parts.push(format!(
                "SELECT * FROM (SELECT 'provider_llm' AS call_kind, call_id, created_at_ms, client_source, route, \
                 model_hash, model_id, display_name, reasoning_effort, fast, status, ttfb_ms, duration_ms, \
                 input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens, \
                 reasoning_tokens, request_type, provider_type, NULL AS pricing_model, \
                 NULL AS input_token_semantics, \
                 CASE WHEN fast = 1 THEN 'fast' ELSE NULL END AS service_tier, \
                 NULL AS pricing_tier, 0 AS cache_write_1h_tokens, \
                 conversation_id, purpose, http_status, error_message \
                 FROM llm_calls WHERE {where_sql} ORDER BY created_at_ms DESC LIMIT {branch_limit})"
            ));
            list_binds.extend(branch_binds);
        }

        // 2. cursor_run_traces 官方透传调用分支（与 `overview.rs` 同口径，命中 route+received 索引）
        let official_route_ok = matches!(
            filter.route.as_deref(),
            None | Some("") | Some("all") | Some("official") | Some("byok_all")
        );
        let official_source_ok = matches!(
            filter.source.as_deref(),
            None | Some("") | Some("all") | Some("cursor") | Some("grok_build")
        );
        if official_route_ok && official_source_ok {
            let mut conds = vec!["route = 'cursor_official'".to_owned()];
            let mut branch_binds = Vec::<SqlBind>::new();
            if let Some(start_ms) = filter.start_ms {
                conds.push("received_at_ms >= ?".into());
                branch_binds.push(SqlBind::Int(start_ms));
            }
            if let Some(end_ms) = filter.end_ms {
                conds.push("received_at_ms < ?".into());
                branch_binds.push(SqlBind::Int(end_ms));
            }
            let norm_model = "CASE \
                WHEN TRIM(COALESCE(model_id, '')) = '' THEN 'Cursor' \
                WHEN TRIM(model_id) = 'default' THEN 'auto' \
                ELSE TRIM(model_id) END";
            let fresh_input = "MAX(0, COALESCE(input_tokens, 0) - COALESCE(cache_read_tokens, 0) - COALESCE(cache_write_tokens, 0))";
            if let Some(model) = filter
                .model
                .as_deref()
                .filter(|m| !m.is_empty() && *m != "all")
            {
                conds.push(format!("({norm_model}) = ?"));
                branch_binds.push(SqlBind::Text(model.to_owned()));
            }
            push_status_cond(&mut conds, filter.status.as_deref());
            if let Some(q) = filter.query.as_deref().filter(|q| !q.trim().is_empty()) {
                let pat = format!("%{}%", escape_like(&q.trim().to_ascii_lowercase()));
                conds.push(format!(
                    "(LOWER({norm_model}) LIKE ? ESCAPE '\\' OR LOWER(request_id) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(conversation_id, '')) LIKE ? ESCAPE '\\')"
                ));
                for _ in 0..3 {
                    branch_binds.push(SqlBind::Text(pat.clone()));
                }
            }
            let where_sql = conds.join(" AND ");
            count_parts.push(format!(
                "(SELECT COUNT(*) FROM cursor_run_traces WHERE {where_sql})"
            ));
            count_binds.extend(branch_binds.iter().cloned());
            list_parts.push(format!(
                "SELECT * FROM (SELECT 'cursor_official' AS call_kind, ('cursor:' || request_id) AS call_id, \
                 received_at_ms AS created_at_ms, 'cursor' AS client_source, 'cursor_official' AS route, \
                 NULL AS model_hash, {norm_model} AS model_id, {norm_model} AS display_name, \
                 NULL AS reasoning_effort, NULL AS fast, status, \
                 CASE WHEN first_response_at_ms IS NOT NULL THEN MAX(0, first_response_at_ms - received_at_ms) ELSE NULL END AS ttfb_ms, \
                 CASE WHEN finished_at_ms IS NOT NULL THEN MAX(0, finished_at_ms - received_at_ms) ELSE NULL END AS duration_ms, \
                 {fresh_input} AS input_tokens, output_tokens, total_tokens, \
                 cache_read_tokens, cache_write_tokens, reasoning_tokens, \
                 'cursor-run-sse' AS request_type, 'cursor-official' AS provider_type, \
                 NULL AS pricing_model, 2 AS input_token_semantics, \
                 NULL AS service_tier, NULL AS pricing_tier, 0 AS cache_write_1h_tokens, \
                 COALESCE(conversation_id, request_id) AS conversation_id, 'chat' AS purpose, \
                 http_status, error_message \
                 FROM cursor_run_traces WHERE {where_sql} ORDER BY received_at_ms DESC LIMIT {branch_limit})"
            ));
            list_binds.extend(branch_binds);
        }

        // 3. external_usage_logs 分支（仅在开启并合并外部日志时参与，命中部分索引 idx_ext_usage_created）
        let ext_route_ok = matches!(
            filter.route.as_deref(),
            None | Some("") | Some("all") | Some("session_log")
        );
        if include_external && ext_route_ok {
            let placeholders = std::iter::repeat_n("?", filter.enabled_external_sources.len())
                .collect::<Vec<_>>()
                .join(", ");
            let mut conds = vec![
                "shadowed_by_call_id IS NULL".to_owned(),
                format!("source IN ({placeholders})"),
            ];
            let mut branch_binds = Vec::<SqlBind>::new();
            for src in &filter.enabled_external_sources {
                branch_binds.push(SqlBind::Text(src.clone()));
            }
            if let Some(start_ms) = filter.start_ms {
                conds.push("created_at_ms >= ?".into());
                branch_binds.push(SqlBind::Int(start_ms));
            }
            if let Some(end_ms) = filter.end_ms {
                conds.push("created_at_ms < ?".into());
                branch_binds.push(SqlBind::Int(end_ms));
            }
            if let Some(source) = filter
                .source
                .as_deref()
                .filter(|s| !s.is_empty() && *s != "all")
            {
                let ext_source = match source {
                    "claude" => "claude_code",
                    other => other,
                };
                conds.push("source = ?".into());
                branch_binds.push(SqlBind::Text(ext_source.to_owned()));
            }
            if let Some(model) = filter
                .model
                .as_deref()
                .filter(|m| !m.is_empty() && *m != "all")
            {
                conds.push("model_id = ?".into());
                branch_binds.push(SqlBind::Text(model.to_owned()));
            }
            push_status_cond(&mut conds, filter.status.as_deref());
            if let Some(q) = filter.query.as_deref().filter(|q| !q.trim().is_empty()) {
                let pat = format!("%{}%", escape_like(&q.trim().to_ascii_lowercase()));
                conds.push(
                    "(LOWER(model_id) LIKE ? ESCAPE '\\' OR LOWER(raw_model_id) LIKE ? ESCAPE '\\' OR LOWER(entry_id) LIKE ? ESCAPE '\\' OR LOWER(COALESCE(session_id,'')) LIKE ? ESCAPE '\\')".into(),
                );
                for _ in 0..4 {
                    branch_binds.push(SqlBind::Text(pat.clone()));
                }
            }
            let where_sql = conds.join(" AND ");
            count_parts.push(format!(
                "(SELECT COUNT(*) FROM external_usage_logs WHERE {where_sql})"
            ));
            count_binds.extend(branch_binds.iter().cloned());
            list_parts.push(format!(
                "SELECT * FROM (SELECT 'session_log' AS call_kind, ('ext:' || entry_id) AS call_id, created_at_ms, \
                 source AS client_source, 'session_log' AS route, NULL AS model_hash, model_id, \
                 model_id AS display_name, reasoning_effort, NULL AS fast, status, ttfb_ms, duration_ms, \
                 fresh_input_tokens AS input_tokens, output_tokens, total_tokens, \
                 cache_read_tokens, cache_write_tokens, reasoning_tokens, \
                 'session_log' AS request_type, provider_label AS provider_type, pricing_model, \
                 input_token_semantics, service_tier, pricing_tier, cache_write_1h_tokens, \
                 COALESCE(session_id, '') AS conversation_id, 'chat' AS purpose, \
                 CASE WHEN status = 'completed' THEN 200 ELSE NULL END AS http_status, NULL AS error_message \
                 FROM external_usage_logs WHERE {where_sql} ORDER BY created_at_ms DESC LIMIT {branch_limit})"
            ));
            list_binds.extend(branch_binds);
        }

        if list_parts.is_empty() {
            return Ok(UnifiedCallPage {
                items: Vec::new(),
                total: 0,
                page,
                page_size,
            });
        }

        // 各分支独立 COUNT 后相加，避免对 20 万+ 行的 UNION ALL 做全量物化计数。
        let count_sql = format!("SELECT {}", count_parts.join(" + "));
        let mut count_query = sqlx::query_scalar::<_, i64>(&count_sql);
        for b in &count_binds {
            count_query = match b {
                SqlBind::Text(s) => count_query.bind(s),
                SqlBind::Int(n) => count_query.bind(*n),
            };
        }
        let total = count_query.fetch_one(&self.pool).await?;

        // 各分支先按索引倒序截取 Top-(offset + page_size)，外层仅对最多 3×(offset+page_size) 行归并排序。
        let union_sql = list_parts.join(" UNION ALL ");
        let list_sql = format!(
            "SELECT call_kind, call_id, created_at_ms, client_source, route, \
             model_hash, model_id, display_name, reasoning_effort, fast, status, ttfb_ms, duration_ms, \
             input_tokens, output_tokens, total_tokens, cache_read_tokens, cache_write_tokens, \
             reasoning_tokens, request_type, provider_type, pricing_model, \
             input_token_semantics, service_tier, pricing_tier, cache_write_1h_tokens, \
             conversation_id, purpose, http_status, error_message \
             FROM ({union_sql}) ORDER BY created_at_ms DESC LIMIT ? OFFSET ?"
        );
        let mut list_query = sqlx::query(&list_sql);
        for b in &list_binds {
            list_query = match b {
                SqlBind::Text(s) => list_query.bind(s),
                SqlBind::Int(n) => list_query.bind(*n),
            };
        }
        list_query = list_query.bind(page_size).bind(offset);
        let rows = list_query.fetch_all(&self.pool).await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in rows {
            let created_at_ms: i64 = row.try_get("created_at_ms")?;
            let call_kind: String = row.try_get("call_kind")?;
            let call_id: String = row.try_get("call_id")?;
            let model_id: String = row.try_get("model_id")?;
            let display_name: String = row.try_get("display_name")?;
            items.push(UnifiedCallSummaryRow {
                call: LlmCallSummary {
                    client_source: row.try_get("client_source")?,
                    route: row.try_get("route")?,
                    call_id: call_id.clone(),
                    run_id: call_id,
                    conversation_id: row.try_get("conversation_id")?,
                    provider_call_index: 0,
                    model_hash: row.try_get("model_hash")?,
                    provider_type: row.try_get("provider_type")?,
                    provider_url: String::new(),
                    request_type: row.try_get("request_type")?,
                    request_url: String::new(),
                    model_id,
                    display_name,
                    reasoning_effort: row.try_get("reasoning_effort")?,
                    fast: row.try_get::<Option<i64>, _>("fast")?.map(|v| v != 0),
                    status: row.try_get("status")?,
                    finish_reason: None,
                    created_at_ms,
                    request_started_at_ms: Some(created_at_ms),
                    response_headers_at_ms: None,
                    first_event_at_ms: None,
                    first_text_at_ms: None,
                    first_valid_response_at_ms: None,
                    finished_at_ms: None,
                    queue_ms: None,
                    ttfb_ms: row.try_get("ttfb_ms")?,
                    ttft_ms: None,
                    ttfr_ms: None,
                    duration_ms: row.try_get("duration_ms")?,
                    input_tokens: row.try_get("input_tokens")?,
                    context_input_tokens: None,
                    output_tokens: row.try_get("output_tokens")?,
                    total_tokens: row.try_get("total_tokens")?,
                    cache_read_tokens: row.try_get("cache_read_tokens")?,
                    cache_write_tokens: row.try_get("cache_write_tokens")?,
                    reasoning_tokens: row.try_get("reasoning_tokens")?,
                    usage: None,
                    message_count: 0,
                    tool_count: 0,
                    request_bytes: None,
                    response_bytes: 0,
                    stream_event_count: 0,
                    http_status: row.try_get("http_status")?,
                    error_kind: None,
                    error_message: row.try_get("error_message")?,
                    detailed: false,
                    purpose: row.try_get("purpose")?,
                },
                call_kind,
                pricing_model: row.try_get("pricing_model")?,
                input_token_semantics: row.try_get("input_token_semantics")?,
                service_tier: row.try_get("service_tier")?,
                pricing_tier: row.try_get("pricing_tier")?,
                cache_write_1h_tokens: row
                    .try_get::<Option<i64>, _>("cache_write_1h_tokens")?
                    .unwrap_or(0),
            });
        }
        Ok(UnifiedCallPage {
            items,
            total,
            page,
            page_size,
        })
    }

    /// 供详情页读取单条外部会话记录。
    pub async fn external_usage_entry(
        &self,
        entry_id: &str,
    ) -> Result<Option<UnifiedCallSummaryRow>> {
        let row = sqlx::query(
            "SELECT entry_id, source, provider_label, session_id, model_id, pricing_model, \
             reasoning_effort, status, created_at_ms, ttfb_ms, duration_ms, input_token_semantics, \
             fresh_input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens, \
             output_tokens, reasoning_tokens, total_tokens, service_tier, pricing_tier \
             FROM external_usage_logs WHERE entry_id = ?",
        )
        .bind(entry_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let entry_id: String = row.try_get("entry_id")?;
        let call_id = format!("ext:{entry_id}");
        let created_at_ms: i64 = row.try_get("created_at_ms")?;
        let model_id: String = row.try_get("model_id")?;
        Ok(Some(UnifiedCallSummaryRow {
            call: LlmCallSummary {
                client_source: row.try_get("source")?,
                route: "session_log".into(),
                call_id: call_id.clone(),
                run_id: call_id,
                conversation_id: row
                    .try_get::<Option<String>, _>("session_id")?
                    .unwrap_or_default(),
                provider_call_index: 0,
                model_hash: None,
                provider_type: row.try_get("provider_label")?,
                provider_url: String::new(),
                request_type: "session_log".into(),
                request_url: String::new(),
                model_id: model_id.clone(),
                display_name: model_id,
                reasoning_effort: row.try_get("reasoning_effort")?,
                fast: None,
                status: row.try_get("status")?,
                finish_reason: None,
                created_at_ms,
                request_started_at_ms: Some(created_at_ms),
                response_headers_at_ms: None,
                first_event_at_ms: None,
                first_text_at_ms: None,
                first_valid_response_at_ms: None,
                finished_at_ms: None,
                queue_ms: None,
                ttfb_ms: row.try_get("ttfb_ms")?,
                ttft_ms: None,
                ttfr_ms: None,
                duration_ms: row.try_get("duration_ms")?,
                input_tokens: row.try_get("fresh_input_tokens")?,
                context_input_tokens: None,
                output_tokens: row.try_get("output_tokens")?,
                total_tokens: row.try_get("total_tokens")?,
                cache_read_tokens: row.try_get("cache_read_tokens")?,
                cache_write_tokens: row.try_get("cache_write_tokens")?,
                reasoning_tokens: row.try_get("reasoning_tokens")?,
                usage: None,
                message_count: 0,
                tool_count: 0,
                request_bytes: None,
                response_bytes: 0,
                stream_event_count: 0,
                http_status: if row.try_get::<String, _>("status")? == "completed" {
                    Some(200)
                } else {
                    None
                },
                error_kind: None,
                error_message: None,
                detailed: false,
                purpose: "chat".into(),
            },
            call_kind: "session_log".into(),
            pricing_model: row.try_get("pricing_model")?,
            input_token_semantics: row.try_get("input_token_semantics")?,
            service_tier: row.try_get("service_tier")?,
            pricing_tier: row.try_get("pricing_tier")?,
            cache_write_1h_tokens: row.try_get("cache_write_1h_tokens")?,
        }))
    }

    pub async fn external_model_hash_map(&self) -> Result<BTreeMap<String, String>> {
        let rows = sqlx::query("SELECT model_hash, model_id FROM model_configs")
            .fetch_all(&self.pool)
            .await?;
        let mut map = BTreeMap::new();
        for row in rows {
            let hash: String = row.try_get("model_hash")?;
            let model_id: String = row.try_get("model_id")?;
            map.insert(hash.to_ascii_lowercase(), model_id);
        }
        Ok(map)
    }

    pub async fn latest_external_sync_ms(&self) -> Result<Option<i64>> {
        let ts: Option<i64> =
            sqlx::query_scalar("SELECT MAX(last_synced_at_ms) FROM session_log_sync")
                .fetch_one(&self.pool)
                .await?;
        Ok(ts)
    }
}

/// 分块预取当前批次命中的 `entry_id` 与 `semantic_id` 去重集合，将 O(N) 次 SQLite 往返降为 O(N/400)。
async fn prefetch_existing_dedup(
    tx: &mut sqlx::Transaction<'_, Sqlite>,
    rows: &[NewExternalUsageRow],
) -> Result<(HashSet<(String, String)>, HashSet<(String, String, i64)>)> {
    let mut by_source_entries = BTreeMap::<&str, Vec<&str>>::new();
    let mut by_source_semantics = BTreeMap::<&str, Vec<&str>>::new();
    for row in rows {
        by_source_entries
            .entry(&row.source)
            .or_default()
            .push(&row.entry_id);
        by_source_semantics
            .entry(&row.source)
            .or_default()
            .push(&row.semantic_id);
    }

    let mut existing_entries = HashSet::new();
    for (source, mut ids) in by_source_entries {
        ids.sort_unstable();
        ids.dedup();
        for chunk in ids.chunks(400) {
            let mut qb: QueryBuilder<'_, Sqlite> =
                QueryBuilder::new("SELECT entry_id FROM session_usage_dedup WHERE source = ");
            qb.push_bind(source).push(" AND entry_id IN (");
            let mut sep = qb.separated(", ");
            for id in chunk {
                sep.push_bind(*id);
            }
            sep.push_unseparated(
                ") UNION SELECT entry_id FROM external_usage_logs WHERE entry_id IN (",
            );
            let mut sep2 = qb.separated(", ");
            for id in chunk {
                sep2.push_bind(*id);
            }
            sep2.push_unseparated(")");
            for found in qb.build().fetch_all(&mut **tx).await? {
                let id: String = found.try_get("entry_id")?;
                existing_entries.insert((source.to_owned(), id));
            }
        }
    }

    let mut existing_semantics = HashSet::new();
    for (source, mut sids) in by_source_semantics {
        sids.sort_unstable();
        sids.dedup();
        for chunk in sids.chunks(450) {
            let mut qb: QueryBuilder<'_, Sqlite> = QueryBuilder::new(
                "SELECT semantic_id, has_entry_id FROM session_usage_dedup WHERE source = ",
            );
            qb.push_bind(source).push(" AND semantic_id IN (");
            let mut sep = qb.separated(", ");
            for sid in chunk {
                sep.push_bind(*sid);
            }
            sep.push_unseparated(")");
            for found in qb.build().fetch_all(&mut **tx).await? {
                let sid: String = found.try_get("semantic_id")?;
                let has_entry: i64 = found.try_get("has_entry_id")?;
                existing_semantics.insert((source.to_owned(), sid, has_entry));
            }
        }
    }

    Ok((existing_entries, existing_semantics))
}

fn escape_like(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

fn push_status_cond(conds: &mut Vec<String>, status: Option<&str>) {
    match status {
        Some("completed") => conds.push("status = 'completed'".into()),
        Some("failed") => conds.push("status IN ('failed', 'error', 'cancelled')".into()),
        Some("cancelled") => conds.push("status = 'cancelled'".into()),
        _ => {}
    }
}

struct ShadowCandidate {
    call_id: String,
    model_lower: String,
    created_at_ms: i64,
    duration_ms: i64,
}

type ShadowKey = (&'static str, i64, i64, i64, i64);

fn shadow_client_for_source(source: &str) -> Option<&'static str> {
    match source {
        "codex" => Some(CallClient::Codex.as_str()),
        "claude_code" | "claude_desktop" => Some(CallClient::Claude.as_str()),
        "grok_build" => Some(CallClient::Cursor.as_str()),
        _ => None,
    }
}

/// 第 3 层防双算（批次预取）：按 `(client_source, 时间窗)` 一次性拉取 `llm_calls` 候选行，
/// 消除写锁事务内的逐行 N+1 查库，并收紧为仅匹配已完成/已结束的 `local_byok` 调用。
async fn prefetch_shadow_candidates(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    rows: &[NewExternalUsageRow],
) -> Result<HashMap<ShadowKey, Vec<ShadowCandidate>>> {
    let mut ranges = BTreeMap::<&'static str, (i64, i64)>::new();
    for row in rows {
        if row.shadowed_by_call_id.is_some() {
            continue;
        }
        let Some(client) = shadow_client_for_source(&row.source) else {
            continue;
        };
        let lo = row.created_at_ms.saturating_sub(SHADOW_LOOKBACK_MS);
        let hi = row.created_at_ms.saturating_add(SHADOW_WINDOW_MS);
        ranges
            .entry(client)
            .and_modify(|(min_ts, max_ts)| {
                *min_ts = (*min_ts).min(lo);
                *max_ts = (*max_ts).max(hi);
            })
            .or_insert((lo, hi));
    }

    let mut index = HashMap::<ShadowKey, Vec<ShadowCandidate>>::new();
    for (client, (min_ts, max_ts)) in ranges {
        let found = sqlx::query(
            "SELECT call_id, model_id, created_at_ms, COALESCE(duration_ms, 0) AS duration_ms, \
             COALESCE(output_tokens, 0) AS output_tokens, \
             COALESCE(cache_read_tokens, 0) AS cache_read_tokens, \
             COALESCE(cache_write_tokens, 0) AS cache_write_tokens, \
             CASE \
                WHEN request_type = 'anthropic' THEN MAX(0, COALESCE(input_tokens, 0)) \
                ELSE MAX(0, COALESCE(input_tokens, 0) - COALESCE(cache_read_tokens, 0) - COALESCE(cache_write_tokens, 0)) \
             END AS fresh_input_tokens \
             FROM llm_calls \
             WHERE client_source = ? \
               AND route IN ('local_byok', 'official') \
               AND status != 'running' \
               AND created_at_ms BETWEEN ? AND ? \
               AND NOT EXISTS ( \
                 SELECT 1 FROM external_usage_logs e \
                 WHERE e.shadowed_by_call_id = llm_calls.call_id \
               )",
        )
        .bind(client)
        .bind(min_ts)
        .bind(max_ts)
        .fetch_all(&mut **tx)
        .await?;
        for r in found {
            let call_id: String = r.try_get("call_id")?;
            let model_id: String = r.try_get("model_id")?;
            let created_at_ms: i64 = r.try_get("created_at_ms")?;
            let duration_ms: i64 = r.try_get::<i64, _>("duration_ms")?.max(0);
            let fresh_input: i64 = r.try_get("fresh_input_tokens")?;
            let output: i64 = r.try_get("output_tokens")?;
            let cache_read: i64 = r.try_get("cache_read_tokens")?;
            let cache_write: i64 = r.try_get("cache_write_tokens")?;
            index
                .entry((client, fresh_input, output, cache_read, cache_write))
                .or_default()
                .push(ShadowCandidate {
                    call_id,
                    model_lower: model_id.trim().to_ascii_lowercase(),
                    created_at_ms,
                    duration_ms,
                });
        }
    }
    Ok(index)
}

fn models_compatible_for_shadow(a: &str, b_lower: &str) -> bool {
    let a_lower = a.trim().to_ascii_lowercase();
    if a_lower.is_empty() || b_lower.is_empty() {
        return true;
    }
    a_lower == b_lower || a_lower.ends_with(b_lower) || b_lower.ends_with(&a_lower)
}

fn match_shadowing_byok_call(
    index: &HashMap<ShadowKey, Vec<ShadowCandidate>>,
    row: &NewExternalUsageRow,
    used_shadow_calls: &mut HashSet<String>,
) -> Option<String> {
    let client = shadow_client_for_source(&row.source)?;
    let key = (
        client,
        row.fresh_input_tokens.max(0),
        row.output_tokens.max(0),
        row.cache_read_tokens.max(0),
        row.cache_write_tokens.max(0),
    );
    let candidates = index.get(&key)?;
    let best = candidates
        .iter()
        .filter(|c| !used_shadow_calls.contains(&c.call_id))
        .filter(|c| {
            // `llm_calls.created_at_ms` 为请求开始时间，外部日志常为响应结束时间；
            // 按 `[start - 60s, start + duration + 60s]` 窗口匹配，兼容慢请求且不误杀窗口外记录。
            let min_ok = c.created_at_ms.saturating_sub(SHADOW_WINDOW_MS);
            let max_ok = c
                .created_at_ms
                .saturating_add(c.duration_ms.clamp(0, SHADOW_LOOKBACK_MS))
                .saturating_add(SHADOW_WINDOW_MS);
            row.created_at_ms >= min_ok && row.created_at_ms <= max_ok
        })
        .filter(|c| models_compatible_for_shadow(&row.model_id, &c.model_lower))
        .min_by_key(|c| {
            // 按预计结束时间 `start + duration` 对齐外部日志时间戳，避免慢请求与同五元组短重试错配。
            c.created_at_ms
                .saturating_add(c.duration_ms.clamp(0, SHADOW_LOOKBACK_MS))
                .abs_diff(row.created_at_ms)
        })?;
    used_shadow_calls.insert(best.call_id.clone());
    Some(best.call_id.clone())
}

/// 跨增量批次升级流式终态快照：仅当同 `source` 下新快照输出或总 Token 严格更大时更新，并修正小时桶差值。
async fn try_upgrade_streaming_snapshot(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    row: &NewExternalUsageRow,
    deltas: &mut BTreeMap<(i64, String, String, String), RollupDelta>,
) -> Result<bool> {
    let Some(old) = sqlx::query(
        "SELECT source, model_id, pricing_tier, status, created_at_ms, \
         fresh_input_tokens, cache_read_tokens, cache_write_tokens, \
         cache_write_1h_tokens, output_tokens, total_tokens, shadowed_by_call_id \
         FROM external_usage_logs WHERE entry_id = ?",
    )
    .bind(&row.entry_id)
    .fetch_optional(&mut **tx)
    .await?
    else {
        return Ok(false);
    };
    let old_source: String = old.try_get("source")?;
    if old_source != row.source {
        return Ok(false);
    }
    let old_output: i64 = old.try_get("output_tokens")?;
    let old_total: i64 = old.try_get("total_tokens")?;
    let new_output = row.output_tokens.max(0);
    let new_total = row.total_tokens.max(0);
    let is_newer = new_output > old_output || (new_output == old_output && new_total > old_total);
    if !is_newer {
        return Ok(false);
    }
    let old_fresh: i64 = old.try_get("fresh_input_tokens")?;
    let old_cr: i64 = old.try_get("cache_read_tokens")?;
    let old_cw: i64 = old.try_get("cache_write_tokens")?;
    let old_cw1h: i64 = old.try_get("cache_write_1h_tokens")?;
    let old_status: String = old.try_get("status")?;
    let old_model: String = old.try_get("model_id")?;
    let old_tier: String = old
        .try_get::<Option<String>, _>("pricing_tier")?
        .unwrap_or_default();
    let old_ts: i64 = old.try_get("created_at_ms")?;
    let shadowed: Option<String> = old.try_get("shadowed_by_call_id")?;
    let new_cw = row.cache_write_tokens.max(0);
    let new_cw1h = row.cache_write_1h_tokens.clamp(0, new_cw);

    sqlx::query(
        "UPDATE external_usage_logs SET \
         model_id = ?, raw_model_id = ?, pricing_model = ?, reasoning_effort = ?, \
         status = ?, created_at_ms = ?, service_tier = ?, pricing_tier = ?, \
         fresh_input_tokens = ?, cache_read_tokens = ?, cache_write_tokens = ?, \
         cache_write_1h_tokens = ?, output_tokens = ?, reasoning_tokens = ?, total_tokens = ? \
         WHERE entry_id = ?",
    )
    .bind(&row.model_id)
    .bind(&row.raw_model_id)
    .bind(&row.pricing_model)
    .bind(&row.reasoning_effort)
    .bind(&row.status)
    .bind(row.created_at_ms)
    .bind(&row.service_tier)
    .bind(&row.pricing_tier)
    .bind(row.fresh_input_tokens.max(0))
    .bind(row.cache_read_tokens.max(0))
    .bind(new_cw)
    .bind(new_cw1h)
    .bind(new_output)
    .bind(row.reasoning_tokens.max(0))
    .bind(new_total)
    .bind(&row.entry_id)
    .execute(&mut **tx)
    .await?;

    if shadowed.is_none() {
        let old_key = (hour_bucket_ms(old_ts), old_source, old_model, old_tier);
        let d_old = deltas.entry(old_key).or_default();
        d_old.calls -= 1;
        if old_status != "completed" {
            d_old.failed_calls -= 1;
        }
        d_old.fresh_input_tokens -= old_fresh;
        d_old.cache_read_tokens -= old_cr;
        d_old.cache_write_tokens -= old_cw;
        d_old.cache_write_1h_tokens -= old_cw1h;
        d_old.output_tokens -= old_output;

        let new_key = (
            hour_bucket_ms(row.created_at_ms),
            row.source.clone(),
            row.model_id.clone(),
            row.pricing_tier.clone().unwrap_or_default(),
        );
        let d_new = deltas.entry(new_key).or_default();
        d_new.calls += 1;
        if row.status != "completed" {
            d_new.failed_calls += 1;
        }
        d_new.fresh_input_tokens += row.fresh_input_tokens.max(0);
        d_new.cache_read_tokens += row.cache_read_tokens.max(0);
        d_new.cache_write_tokens += new_cw;
        d_new.cache_write_1h_tokens += new_cw1h;
        d_new.output_tokens += new_output;
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{migrate::Migrator, sqlite::SqliteConnectOptions, SqlitePool};

    fn sample_row(
        entry_id: &str,
        semantic_id: &str,
        source: &str,
        created_at_ms: i64,
        fresh_input: i64,
        output: i64,
        cache_read: i64,
    ) -> NewExternalUsageRow {
        NewExternalUsageRow {
            entry_id: entry_id.into(),
            semantic_id: semantic_id.into(),
            has_entry_id: true,
            source: source.into(),
            provider_label: "session_log".into(),
            session_id: Some("sess-1".into()),
            model_id: "gpt-6-luna".into(),
            raw_model_id: "gpt-6-luna".into(),
            pricing_model: Some("gpt-6-luna".into()),
            reasoning_effort: Some("high".into()),
            status: "completed".into(),
            created_at_ms,
            ttfb_ms: Some(500),
            duration_ms: Some(1500),
            input_token_semantics: 1,
            fresh_input_tokens: fresh_input,
            cache_read_tokens: cache_read,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: output,
            reasoning_tokens: 0,
            total_tokens: fresh_input + cache_read + output,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: "/tmp/codex.jsonl".into(),
        }
    }

    fn sample_cursor(file_path: &str, source: &str) -> ExternalSyncCursor {
        ExternalSyncCursor {
            file_path: file_path.into(),
            source: source.into(),
            last_modified_ms: 1000,
            last_file_size: 200,
            last_line_offset: 1,
            last_byte_offset: Some(200),
            last_tail_fingerprint: Some(42),
            parser_state_json: None,
            last_synced_at_ms: 2000,
        }
    }

    #[tokio::test]
    async fn upgrades_from_0032_preserving_existing_calls() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("upgrade.db");
        let opts = SqliteConnectOptions::new()
            .filename(&db_path)
            .create_if_missing(true);
        let pool = SqlitePool::connect_with(opts).await.unwrap();
        let mut migrator = Migrator::new(std::path::Path::new("./migrations"))
            .await
            .unwrap();
        migrator.migrations = std::borrow::Cow::Owned(
            migrator
                .migrations
                .iter()
                .filter(|m| m.version <= 32)
                .cloned()
                .collect(),
        );
        migrator.run(&pool).await.unwrap();
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose) VALUES ('c1', 'r1', 'conv1', 1, 'codex', 'local_byok', 'responses', \
             'openai', 'https://api.openai.com', 'https://api.openai.com/v1/responses', \
             'gpt-6-luna', 'GPT-6 Luna', 'completed', 1700000000000, 1200, 50, 1000, 0, \
             1, 0, 0, 'chat')",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool.close().await;

        let url = format!("sqlite://{}", db_path.display());
        let store = Store::connect(&url).await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM llm_calls WHERE call_id = 'c1'")
            .fetch_one(store.pool())
            .await
            .unwrap();
        assert_eq!(count, 1);
        let table_exists: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'external_usage_logs'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(table_exists, 1);
    }

    #[tokio::test]
    async fn commit_dedup_replace_and_byok_shadowing_work_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("ext.db").display());
        let store = Store::connect(&url).await.unwrap();
        let base_ts = 1_700_000_000_000_i64;

        // 写入一条 BYOK Codex 调用：input=1200, cache_read=1000 → fresh=200, output=50
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose) VALUES ('byok-1', 'r1', 'conv1', 1, 'codex', 'local_byok', 'responses', \
             'openai', 'https://api.openai.com', 'https://api.openai.com/v1/responses', \
             'gpt-6-luna', 'GPT-6 Luna', 'completed', ?, 1200, 50, 1000, 0, 1, 0, 0, 'chat')",
        )
        .bind(base_ts)
        .execute(store.pool())
        .await
        .unwrap();

        let cursor = sample_cursor("/tmp/codex.jsonl", "codex");
        let rows = vec![
            // ±60s 内且 token 完全吻合，应被消影防双算
            sample_row("e1", "sem-1", "codex", base_ts + 5_000, 200, 50, 1000),
            // 正常外部条目
            sample_row("e2", "sem-2", "codex", base_ts + 10_000, 300, 80, 500),
            // 同语义重复条目
            sample_row("e3", "sem-2", "codex", base_ts + 10_000, 300, 80, 500),
            // 窗口外条目，不应误消影
            sample_row("e4", "sem-4", "codex", base_ts + 120_000, 200, 50, 1000),
        ];
        let stats = store
            .commit_external_usage_batch("/tmp/codex.jsonl", false, &rows, &cursor)
            .await
            .unwrap();
        assert_eq!(stats.inserted, 3);
        assert_eq!(stats.shadowed, 1);
        assert_eq!(stats.dedup_skipped, 1);

        // 幂等再提交一次不应新增
        let replay = store
            .commit_external_usage_batch("/tmp/codex.jsonl", false, &rows, &cursor)
            .await
            .unwrap();
        assert_eq!(replay.inserted, 0);
        assert_eq!(replay.dedup_skipped, 4);

        // 小时桶只应计入未消影的 2 条（e2 + e4）
        let (totals, _) = store
            .external_overview_data(
                Some(base_ts - HOUR_MS),
                Some(base_ts + HOUR_MS),
                &["codex".into()],
                HOUR_MS,
            )
            .await
            .unwrap();
        assert_eq!(totals.calls, 2);
        assert_eq!(totals.fresh_input_tokens, 500);
        assert_eq!(totals.output_tokens, 130);

        // 文件重写回退重扫（replace_file=true）应先回减旧小时桶，再写入新值（含档位与 1h 缓存）
        let mut tiered = sample_row("e5", "sem-5", "codex", base_ts + 20_000, 700, 40, 0);
        tiered.cache_write_tokens = 200;
        tiered.cache_write_1h_tokens = 120;
        tiered.service_tier = Some("fast".into());
        tiered.pricing_tier = Some("fast,long_context".into());
        let replaced = vec![tiered];
        store
            .commit_external_usage_batch("/tmp/codex.jsonl", true, &replaced, &cursor)
            .await
            .unwrap();
        let (after, after_buckets) = store
            .external_overview_data(
                Some(base_ts - HOUR_MS),
                Some(base_ts + HOUR_MS),
                &["codex".into()],
                HOUR_MS,
            )
            .await
            .unwrap();
        assert_eq!(after.calls, 1);
        assert_eq!(after.fresh_input_tokens, 700);
        assert_eq!(after.output_tokens, 40);
        let first_model = after_buckets
            .values()
            .next()
            .unwrap()
            .models
            .first()
            .unwrap();
        assert_eq!(
            first_model.pricing_tier.as_deref(),
            Some("fast,long_context")
        );
        assert_eq!(first_model.cache_write_1h_tokens, 120);

        // 统一分页可同时返回 BYOK 与外部会话日志，以及 cursor_official 官方调用
        sqlx::query(
            "INSERT INTO cursor_run_traces(request_id, conversation_id, route, model_id, status, \
             received_at_ms, input_tokens, output_tokens, total_tokens, cache_read_tokens, \
             cache_write_tokens, request_bytes, response_bytes, response_event_count) \
             VALUES ('trace-1', 'conv-t', 'cursor_official', 'default', 'completed', ?, 1000, 100, 1100, 800, 0, 10, 20, 1)",
        )
        .bind(base_ts + 30_000)
        .execute(store.pool())
        .await
        .unwrap();

        let page = store
            .unified_calls_page(&UnifiedCallFilter {
                page: 1,
                page_size: 10,
                include_external: true,
                enabled_external_sources: vec!["codex".into()],
                ..UnifiedCallFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(page.total, 3);
        assert_eq!(page.items.len(), 3);

        let official_page = store
            .unified_calls_page(&UnifiedCallFilter {
                page: 1,
                page_size: 10,
                route: Some("official".into()),
                include_external: true,
                enabled_external_sources: vec!["codex".into()],
                ..UnifiedCallFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(official_page.total, 1);
        assert_eq!(official_page.items[0].call.model_id, "auto");
        assert_eq!(official_page.items[0].call_kind, "cursor_official");

        // 非整点边界精确过滤外部日志，不把窗口前 20s 的记录混进来
        let (sub_hour_totals, _) = store
            .external_overview_data(
                Some(base_ts + 25_000),
                Some(base_ts + HOUR_MS),
                &["codex".into()],
                HOUR_MS,
            )
            .await
            .unwrap();
        assert_eq!(sub_hour_totals.calls, 0);

        // 整点边界但按分钟分桶时必须查明细表，将记录落到真实分钟桶而不是堆到整点
        let hour_start = hour_bucket_ms(base_ts);
        let minute_ts = hour_start + 7 * 60_000;
        let min_row = sample_row("e-min", "sem-min", "codex", minute_ts, 120, 30, 0);
        store
            .commit_external_usage_batch(
                "/tmp/codex-min.jsonl",
                false,
                &[min_row],
                &sample_cursor("/tmp/codex-min.jsonl", "codex"),
            )
            .await
            .unwrap();
        let (min_totals, min_buckets) = store
            .external_overview_data(
                Some(hour_start),
                Some(hour_start + HOUR_MS),
                &["codex".into()],
                60_000,
            )
            .await
            .unwrap();
        assert!(min_totals.calls >= 1);
        assert!(min_buckets.contains_key(&minute_ts));
    }

    #[tokio::test]
    async fn cross_source_entry_id_collision_never_creates_ghost_rollup() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("ghost.db").display());
        let store = Store::connect(&url).await.unwrap();
        let ts = 1_790_000_000_000_i64;
        let mk_row = |source: &str, file: &str| NewExternalUsageRow {
            entry_id: "shared-id-1".into(),
            semantic_id: format!("{source}:sem-1"),
            has_entry_id: true,
            source: source.into(),
            provider_label: "session_log".into(),
            session_id: Some("s1".into()),
            model_id: "gpt-6-luna".into(),
            raw_model_id: "gpt-6-luna".into(),
            pricing_model: None,
            reasoning_effort: None,
            status: "completed".into(),
            created_at_ms: ts,
            ttfb_ms: None,
            duration_ms: None,
            input_token_semantics: 1,
            fresh_input_tokens: 100,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            cache_write_1h_tokens: 0,
            output_tokens: 20,
            reasoning_tokens: 0,
            total_tokens: 120,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: file.into(),
        };
        let mk_cursor = |source: &str, file: &str| ExternalSyncCursor {
            file_path: file.into(),
            source: source.into(),
            last_modified_ms: ts,
            last_file_size: 10,
            last_line_offset: 1,
            last_byte_offset: None,
            last_tail_fingerprint: None,
            parser_state_json: None,
            last_synced_at_ms: ts,
        };
        let written = store
            .commit_external_usage_files(&[
                FileUsageBatch {
                    source_file: "f1.jsonl".into(),
                    replace_file: false,
                    rows: vec![mk_row("codex", "f1.jsonl")],
                    cursor: mk_cursor("codex", "f1.jsonl"),
                },
                FileUsageBatch {
                    source_file: "f2.jsonl".into(),
                    replace_file: false,
                    rows: vec![mk_row("claude_code", "f2.jsonl")],
                    cursor: mk_cursor("claude_code", "f2.jsonl"),
                },
            ])
            .await
            .unwrap();
        assert_eq!(written.inserted, 1);
        assert_eq!(written.dedup_skipped, 1);
        let rollup_calls: i64 =
            sqlx::query_scalar("SELECT COALESCE(SUM(calls), 0) FROM external_usage_hourly_rollups")
                .fetch_one(store.pool())
                .await
                .unwrap();
        assert_eq!(rollup_calls, 1);
    }

    #[tokio::test]
    async fn streaming_snapshot_upgrade_syncs_hour_and_tier_and_shadow_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!(
            "sqlite://{}",
            dir.path().join("upgrade_shadow.db").display()
        );
        let store = Store::connect(&url).await.unwrap();
        let base_ts = 1_790_000_000_000_i64;
        let next_hour_ts = hour_bucket_ms(base_ts) + HOUR_MS + 10_000;

        // 1. 写入 1 笔 BYOK Codex 调用
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose) VALUES ('byok-once', 'r1', 'conv1', 1, 'codex', 'local_byok', 'responses', \
             'openai', 'https://api.openai.com', 'https://api.openai.com/v1/responses', \
             'gpt-6-luna', 'GPT-6 Luna', 'completed', ?, 1200, 50, 1000, 0, 1, 0, 0, 'chat')",
        )
        .bind(base_ts)
        .execute(store.pool())
        .await
        .unwrap();

        // 2. 同事务跨两个文件批出现两条同 token 外部记录，仅 1 条可被该 call_id 消影
        let r1 = sample_row("sh-1", "sem-sh-1", "codex", base_ts + 2_000, 200, 50, 1000);
        let r2 = sample_row("sh-2", "sem-sh-2", "codex", base_ts + 3_000, 200, 50, 1000);
        let w1 = store
            .commit_external_usage_files(&[
                FileUsageBatch {
                    source_file: "a.jsonl".into(),
                    replace_file: false,
                    rows: vec![r1],
                    cursor: sample_cursor("a.jsonl", "codex"),
                },
                FileUsageBatch {
                    source_file: "b.jsonl".into(),
                    replace_file: false,
                    rows: vec![r2],
                    cursor: sample_cursor("b.jsonl", "codex"),
                },
            ])
            .await
            .unwrap();
        assert_eq!(w1.shadowed, 1);

        // 下一事务再来一条同 token 记录，也不应复用已被占用的 byok-once
        let r3 = sample_row("sh-3", "sem-sh-3", "codex", base_ts + 4_000, 200, 50, 1000);
        let w2 = store
            .commit_external_usage_batch(
                "c.jsonl",
                false,
                &[r3],
                &sample_cursor("c.jsonl", "codex"),
            )
            .await
            .unwrap();
        assert_eq!(w2.shadowed, 0);

        // 3. Claude Code 流式快照跨小时与档位升级后，明细与小时桶须完全一致
        let mut cc1 = sample_row(
            "cc-1",
            "sem-cc-1",
            "claude_code",
            base_ts + 1_000,
            100,
            10,
            0,
        );
        cc1.pricing_tier = Some("standard".into());
        store
            .commit_external_usage_batch(
                "cc.jsonl",
                false,
                &[cc1],
                &sample_cursor("cc.jsonl", "claude_code"),
            )
            .await
            .unwrap();

        let mut cc2 = sample_row("cc-1", "sem-cc-1", "claude_code", next_hour_ts, 100, 80, 0);
        cc2.pricing_tier = Some("fast".into());
        store
            .commit_external_usage_batch(
                "cc.jsonl",
                false,
                &[cc2],
                &sample_cursor("cc.jsonl", "claude_code"),
            )
            .await
            .unwrap();

        let (detail_ts, detail_tier): (i64, String) = sqlx::query_as(
            "SELECT created_at_ms, pricing_tier FROM external_usage_logs WHERE entry_id = 'cc-1'",
        )
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(detail_ts, next_hour_ts);
        assert_eq!(detail_tier, "fast");
        let old_bucket_calls: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(calls), 0) FROM external_usage_hourly_rollups \
             WHERE source = 'claude_code' AND bucket_start_ms = ?",
        )
        .bind(hour_bucket_ms(base_ts))
        .fetch_one(store.pool())
        .await
        .unwrap();
        let new_bucket_calls: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(calls), 0) FROM external_usage_hourly_rollups \
             WHERE source = 'claude_code' AND bucket_start_ms = ? AND pricing_tier = 'fast'",
        )
        .bind(hour_bucket_ms(next_hour_ts))
        .fetch_one(store.pool())
        .await
        .unwrap();
        assert_eq!(old_bucket_calls, 0);
        assert_eq!(new_bucket_calls, 1);

        // 4. byok_all 同时包含 local_byok 与 cursor_official，不包含外部日志
        sqlx::query(
            "INSERT INTO cursor_run_traces(request_id, conversation_id, route, model_id, status, \
             received_at_ms, input_tokens, output_tokens, total_tokens, cache_read_tokens, \
             cache_write_tokens, request_bytes, response_bytes, response_event_count) \
             VALUES ('trace-all', 'conv-t', 'cursor_official', 'auto', 'completed', ?, 500, 50, 550, 400, 0, 10, 20, 1)",
        )
        .bind(base_ts + 5_000)
        .execute(store.pool())
        .await
        .unwrap();
        let byok_all = store
            .unified_calls_page(&UnifiedCallFilter {
                page: 1,
                page_size: 10,
                route: Some("byok_all".into()),
                include_external: true,
                enabled_external_sources: vec!["codex".into(), "claude_code".into()],
                ..UnifiedCallFilter::default()
            })
            .await
            .unwrap();
        assert_eq!(byok_all.total, 2);
    }

    #[tokio::test]
    async fn shadows_official_route_and_long_duration_calls() {
        let dir = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", dir.path().join("shadow_ext.db").display());
        let store = Store::connect(&url).await.unwrap();
        let base_ts = 1_798_000_000_000_i64;

        // 1. Codex official 透传（如 codex-auto-review）应消影对应外部日志，杜绝双算
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, duration_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose) VALUES ('off-1', 'r1', 'c1', 1, 'codex', 'official', 'responses', \
             'openai', 'https://chatgpt.com', 'https://chatgpt.com/backend-api/codex/responses', \
             'codex-auto-review', 'codex-auto-review', 'completed', ?, 2000, 1200, 50, 1000, 0, 1, 0, 0, 'chat')",
        )
        .bind(base_ts)
        .execute(store.pool())
        .await
        .unwrap();

        // 2. 耗时 95s 的慢请求：外部日志完成时间落在 start + 98s（> 60s），仍应消影
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, duration_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose) VALUES ('slow-1', 'r2', 'c2', 1, 'codex', 'local_byok', 'responses', \
             'openai', 'https://api.example.com', 'https://api.example.com/v1/responses', \
             'global:deepseek-v4.1-flash', 'global:deepseek-v4.1-flash', 'completed', ?, 95000, 1500, 80, 1200, 0, 1, 0, 0, 'chat')",
        )
        .bind(base_ts)
        .execute(store.pool())
        .await
        .unwrap();

        let mut ext_off = sample_row("e-off", "sem-off", "codex", base_ts + 4_000, 200, 50, 1000);
        ext_off.model_id = "codex-auto-review".into();
        let mut ext_slow = sample_row(
            "e-slow",
            "sem-slow",
            "codex",
            base_ts + 98_000,
            300,
            80,
            1200,
        );
        ext_slow.model_id = "global:deepseek-v4.1-flash".into();

        let written = store
            .commit_external_usage_batch(
                "/tmp/shadow.jsonl",
                false,
                &[ext_off, ext_slow],
                &sample_cursor("/tmp/shadow.jsonl", "codex"),
            )
            .await
            .unwrap();
        assert_eq!(written.shadowed, 2);
    }

    #[test]
    fn shadow_match_prefers_closest_estimated_end_time() {
        let base_ts = 1_798_000_000_000_i64;
        let key: ShadowKey = ("codex", 300, 80, 1200, 0);
        let mut index = HashMap::new();
        index.insert(
            key,
            vec![
                // 慢请求：start=T, duration=95s -> 预计结束 T+95s
                ShadowCandidate {
                    call_id: "slow-call".into(),
                    model_lower: "gpt-6-luna".into(),
                    created_at_ms: base_ts,
                    duration_ms: 95_000,
                },
                // 恰好在 T+94s 启动但耗时仅 1s 的另一笔请求 -> 预计结束 T+95s；测试外部日志在 T+98s（更靠近前者 T+95s 对比 T+94s 短请求）
                ShadowCandidate {
                    call_id: "short-call".into(),
                    model_lower: "gpt-6-luna".into(),
                    created_at_ms: base_ts + 92_000,
                    duration_ms: 1_000,
                },
            ],
        );
        let mut row = sample_row("e-1", "s-1", "codex", base_ts + 95_500, 300, 80, 1200);
        row.model_id = "gpt-6-luna".into();
        let mut used = HashSet::new();
        // 慢请求预计结束 T+95s（距日志 0.5s），短请求预计结束 T+93s（距日志 2.5s），应精准命中慢请求。
        assert_eq!(
            match_shadowing_byok_call(&index, &row, &mut used).as_deref(),
            Some("slow-call")
        );
    }
}
