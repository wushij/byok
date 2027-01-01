//! Provides aggregate data for the control API.
//! Efficient database aggregates for the desktop overview.

use std::collections::BTreeMap;

use chrono::Utc;
use sqlx::Row;

use crate::{
    model::{ModelTokenUsage, Overview, OverviewMetrics, TokenUsageBucket, TokenUsageGranularity},
    Result,
};

use super::Store;

const OVERVIEW_DAYS: u64 = 365;
const MAX_RANGE_BUCKETS: i64 = 60;
const MAX_EXPLICIT_BUCKETS: i64 = 1440;
const MINUTE_MS: i64 = 60_000;
const HOUR_MS: i64 = 60 * MINUTE_MS;
const DAY_MS: i64 = 24 * HOUR_MS;

#[derive(Default)]
struct AggregateTotals {
    llm_calls: i64,
    successful_calls: i64,
    failed_calls: i64,
    input_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
    output_tokens: i64,
}

impl AggregateTotals {
    fn add_row(&mut self, row: &sqlx::sqlite::SqliteRow) -> Result<()> {
        self.llm_calls = self
            .llm_calls
            .saturating_add(row.try_get::<i64, _>("llm_calls")?);
        self.successful_calls = self
            .successful_calls
            .saturating_add(row.try_get::<i64, _>("successful_calls")?);
        self.failed_calls = self
            .failed_calls
            .saturating_add(row.try_get::<i64, _>("failed_calls")?);
        self.input_tokens = self
            .input_tokens
            .saturating_add(row.try_get::<i64, _>("input_tokens")?);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(row.try_get::<i64, _>("cache_read_tokens")?);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(row.try_get::<i64, _>("cache_write_tokens")?);
        self.output_tokens = self
            .output_tokens
            .saturating_add(row.try_get::<i64, _>("output_tokens")?);
        Ok(())
    }

    fn into_metrics(self) -> OverviewMetrics {
        build_metrics(
            self.llm_calls,
            self.successful_calls,
            self.failed_calls,
            self.input_tokens,
            self.cache_read_tokens,
            self.cache_write_tokens,
            self.output_tokens,
        )
    }
}

fn merge_bucket_model(
    recorded: &mut BTreeMap<i64, TokenUsageBucket>,
    bucket_start_ms: i64,
    model: ModelTokenUsage,
) {
    let bucket = recorded
        .entry(bucket_start_ms)
        .or_insert_with(|| TokenUsageBucket {
            bucket_start_ms,
            ..TokenUsageBucket::default()
        });
    bucket.input_tokens = bucket.input_tokens.saturating_add(model.input_tokens);
    bucket.cache_read_tokens = bucket
        .cache_read_tokens
        .saturating_add(model.cache_read_tokens);
    bucket.cache_write_tokens = bucket
        .cache_write_tokens
        .saturating_add(model.cache_write_tokens);
    bucket.output_tokens = bucket.output_tokens.saturating_add(model.output_tokens);
    if let Some(existing) = bucket.models.iter_mut().find(|entry| {
        entry.model_hash == model.model_hash
            && entry.model_id == model.model_id
            && entry.pricing_tier == model.pricing_tier
    }) {
        existing.llm_calls = existing.llm_calls.saturating_add(model.llm_calls);
        existing.input_tokens = existing.input_tokens.saturating_add(model.input_tokens);
        existing.cache_read_tokens = existing
            .cache_read_tokens
            .saturating_add(model.cache_read_tokens);
        existing.cache_write_tokens = existing
            .cache_write_tokens
            .saturating_add(model.cache_write_tokens);
        existing.cache_write_1h_tokens = existing
            .cache_write_1h_tokens
            .saturating_add(model.cache_write_1h_tokens);
        existing.output_tokens = existing.output_tokens.saturating_add(model.output_tokens);
    } else {
        bucket.models.push(model);
    }
}

impl Store {
    pub async fn overview(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
    ) -> Result<Overview> {
        self.overview_tz(start_ms, end_ms, model_hashes, bucket_ms, 0)
            .await
    }

    pub async fn overview_tz(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
        tz_offset_ms: i64,
    ) -> Result<Overview> {
        self.overview_filtered(
            start_ms,
            end_ms,
            model_hashes,
            bucket_ms,
            tz_offset_ms,
            None,
            true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn overview_filtered(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
        tz_offset_ms: i64,
        client_sources_json: Option<&str>,
        include_cursor_official: bool,
    ) -> Result<Overview> {
        let clamped_tz = tz_offset_ms.clamp(-14 * HOUR_MS, 14 * HOUR_MS);
        let (token_usage_granularity, bucket_ms, series_start_ms, bucket_count) =
            token_usage_buckets(start_ms, end_ms, bucket_ms, clamped_tz);
        let effective_tz = if bucket_ms >= DAY_MS { clamped_tz } else { 0 };
        // 当有序的时间序列范围与指标范围完全重合时（常见于「今天」「7天」「30天」及分块小时查询），
        // 直接复用一次带索引的范围扫描 + 分组，同时得出 metrics 与分桶序列，避免重复扫表。
        let series_covers_range =
            matches!((start_ms, end_ms), (Some(s), Some(_)) if series_start_ms <= s);

        let fallback_metrics = if series_covers_range {
            None
        } else {
            // 合计的时间条件只在真有边界时出现。
            //
            // 为什么不留 `? IS NULL OR created_at_ms >= ?`：`? IS NULL` 不引用任何列，OR 子句
            // 拆不成索引约束，`llm_calls_created` 用不上。
            // 为什么两端都没给时**也不**绑一个"覆盖全表"的宽区间：合计要读整行，实测 20 万行
            // 下宽区间会把计划从顺序扫推成"索引 + 回表"（13.2ms vs 8.2ms）。无区间 = 全部历史
            // （调用列表那句"共 N 条"就按它算），这个语义下顺序扫就是最快的形状。
            // 只给了上界时才问一次最早的行（`MIN(created_at_ms)` 走 `llm_calls_created`，是一次
            // 索引定位），把下界补成具体值——这样谓词才可 sarg，显式区间的调用方真的走上索引。
            let range = match (start_ms, end_ms) {
                (Some(start_ms), Some(end_ms)) => Some((start_ms, end_ms)),
                (Some(start_ms), None) => Some((start_ms, i64::MAX)),
                (None, Some(end_ms)) => Some((earliest_call_ms(&self.pool).await?, end_ms)),
                (None, None) => None,
            };
            let aggregate = aggregate_predicates(
                range.is_some(),
                model_hashes.is_some(),
                client_sources_json.is_some(),
            );
            // 把调用状态计数与 Token 求和合并到同一条查询中，减少一次全表或索引回表扫描。
            let metrics_sql = format!(
                "SELECT
                    COALESCE(SUM(status != 'running'), 0) AS llm_calls,
                    COALESCE(SUM(status = 'completed'), 0) AS successful_calls,
                    COALESCE(SUM(status != 'running' AND status != 'completed'), 0) AS failed_calls,
                    COALESCE(SUM({fresh_input}), 0) AS input_tokens,
                    COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0) AS cache_read_tokens,
                    COALESCE(SUM(COALESCE(cache_write_tokens, 0)), 0) AS cache_write_tokens,
                    COALESCE(SUM(COALESCE(output_tokens, 0)), 0) AS output_tokens
                 FROM llm_calls{}",
                where_clause(&aggregate),
                fresh_input = fresh_input_sql(),
            );
            let mut metrics_query = sqlx::query(&metrics_sql);
            if let Some((start_ms, end_ms)) = range {
                metrics_query = metrics_query.bind(start_ms).bind(end_ms);
            }
            if let Some(model_hashes) = model_hashes {
                metrics_query = metrics_query.bind(model_hashes);
            }
            if let Some(clients) = client_sources_json {
                metrics_query = metrics_query.bind(clients);
            }
            let mut totals = AggregateTotals::default();
            totals.add_row(&metrics_query.fetch_one(&self.pool).await?)?;

            // Cursor / Grok 官方透传调用仅落在 `cursor_run_traces`（`route = 'cursor_official'`），
            // `model_hash` 恒为 NULL：未按模型哈希筛选且来源包含官方透传时合入概览汇总。
            if model_hashes.is_none() && include_cursor_official {
                let official_predicates =
                    cursor_official_predicates(start_ms.is_some(), end_ms.is_some());
                let official_sql = format!(
                    "SELECT
                        COALESCE(SUM(status != 'running'), 0) AS llm_calls,
                        COALESCE(SUM(status = 'completed'), 0) AS successful_calls,
                        COALESCE(SUM(status != 'running' AND status != 'completed'), 0) AS failed_calls,
                        COALESCE(SUM({fresh_input}), 0) AS input_tokens,
                        COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0) AS cache_read_tokens,
                        COALESCE(SUM(COALESCE(cache_write_tokens, 0)), 0) AS cache_write_tokens,
                        COALESCE(SUM(COALESCE(output_tokens, 0)), 0) AS output_tokens
                     FROM cursor_run_traces{}",
                    where_clause(&official_predicates),
                    fresh_input = cursor_official_fresh_input_sql(),
                );
                let mut official_query = sqlx::query(&official_sql);
                if let Some(start_ms) = start_ms {
                    official_query = official_query.bind(start_ms);
                }
                if let Some(end_ms) = end_ms {
                    official_query = official_query.bind(end_ms);
                }
                totals.add_row(&official_query.fetch_one(&self.pool).await?)?;
            }

            Some(totals.into_metrics())
        };

        // 一行 = 时间桶 × 模型身份（`model_hash`，`model_id`）。父桶的合计字段由这些
        // 分组求和而来，所以「合计 = 各模型之和」是构造出来的恒等式。
        let series_window_start = start_ms.unwrap_or(series_start_ms).max(series_start_ms);
        let series_sql = format!(
            "SELECT
                (((created_at_ms + {effective_tz}) / {bucket_ms}) * {bucket_ms} - {effective_tz}) AS bucket_start_ms,
                model_hash,
                model_id,
                CASE WHEN client_source = 'codex' AND fast = 1 THEN 1 ELSE 0 END AS codex_fast,
                CASE WHEN client_source = 'codex' AND ({fresh_input} + COALESCE(cache_read_tokens, 0) + COALESCE(cache_write_tokens, 0)) > {long_ctx} THEN 1 ELSE 0 END AS codex_long_ctx,
                MAX(display_name) AS display_name,
                COALESCE(SUM(status != 'running'), 0) AS llm_calls,
                COALESCE(SUM(status = 'completed'), 0) AS successful_calls,
                COALESCE(SUM(status != 'running' AND status != 'completed'), 0) AS failed_calls,
                COALESCE(SUM({fresh_input}), 0) AS input_tokens,
                COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0) AS cache_read_tokens,
                COALESCE(SUM(COALESCE(cache_write_tokens, 0)), 0) AS cache_write_tokens,
                COALESCE(SUM(COALESCE(output_tokens, 0)), 0) AS output_tokens
             FROM llm_calls{}
             GROUP BY bucket_start_ms, model_hash, model_id, codex_fast, codex_long_ctx
             ORDER BY bucket_start_ms, model_hash, model_id, codex_fast, codex_long_ctx",
            where_clause(&aggregate_predicates(
                true,
                model_hashes.is_some(),
                client_sources_json.is_some(),
            )),
            fresh_input = fresh_input_sql(),
            long_ctx = crate::external_usage::codex_pricing::LONG_CONTEXT_THRESHOLD,
        );
        let mut series_query = sqlx::query(&series_sql)
            .bind(series_window_start)
            .bind(end_ms.unwrap_or(i64::MAX));
        if let Some(model_hashes) = model_hashes {
            series_query = series_query.bind(model_hashes);
        }
        if let Some(clients) = client_sources_json {
            series_query = series_query.bind(clients);
        }
        let rows = series_query.fetch_all(&self.pool).await?;
        let mut recorded = BTreeMap::<i64, TokenUsageBucket>::new();
        let mut series_totals = AggregateTotals::default();
        for row in rows {
            if series_covers_range {
                series_totals.add_row(&row)?;
            }
            let bucket_start_ms: i64 = row.try_get("bucket_start_ms")?;
            let model_id: String = row.try_get("model_id")?;
            let codex_fast: i64 = row.try_get("codex_fast")?;
            let codex_long_ctx: i64 = row.try_get("codex_long_ctx")?;
            let pricing_tier = if codex_fast != 0 || codex_long_ctx != 0 {
                let speed = if codex_fast != 0 {
                    crate::external_usage::codex_pricing::SpeedTier::Fast
                } else {
                    crate::external_usage::codex_pricing::SpeedTier::Standard
                };
                let total_input = if codex_long_ctx != 0 {
                    crate::external_usage::codex_pricing::LONG_CONTEXT_THRESHOLD + 1
                } else {
                    0
                };
                crate::external_usage::codex_pricing::compute_pricing_tier(
                    "codex",
                    &model_id,
                    speed,
                    bucket_start_ms,
                    total_input,
                )
                .map(str::to_owned)
            } else {
                None
            };
            let model = ModelTokenUsage {
                model_hash: row.try_get("model_hash")?,
                model_id,
                display_name: row.try_get("display_name")?,
                llm_calls: non_negative(row.try_get("llm_calls")?),
                input_tokens: non_negative(row.try_get("input_tokens")?),
                cache_read_tokens: non_negative(row.try_get("cache_read_tokens")?),
                cache_write_tokens: non_negative(row.try_get("cache_write_tokens")?),
                output_tokens: non_negative(row.try_get("output_tokens")?),
                pricing_tier,
                cache_write_1h_tokens: 0,
            };
            merge_bucket_model(&mut recorded, bucket_start_ms, model);
        }

        if model_hashes.is_none() && include_cursor_official {
            let official_predicates = cursor_official_predicates(true, end_ms.is_some());
            let official_series_sql = format!(
                "SELECT
                    (((received_at_ms + {effective_tz}) / {bucket_ms}) * {bucket_ms} - {effective_tz}) AS bucket_start_ms,
                    {model_id} AS normalized_model_id,
                    COALESCE(SUM(status != 'running'), 0) AS llm_calls,
                    COALESCE(SUM(status = 'completed'), 0) AS successful_calls,
                    COALESCE(SUM(status != 'running' AND status != 'completed'), 0) AS failed_calls,
                    COALESCE(SUM({fresh_input}), 0) AS input_tokens,
                    COALESCE(SUM(COALESCE(cache_read_tokens, 0)), 0) AS cache_read_tokens,
                    COALESCE(SUM(COALESCE(cache_write_tokens, 0)), 0) AS cache_write_tokens,
                    COALESCE(SUM(COALESCE(output_tokens, 0)), 0) AS output_tokens
                 FROM cursor_run_traces{}
                 GROUP BY bucket_start_ms, normalized_model_id
                 ORDER BY bucket_start_ms, normalized_model_id",
                where_clause(&official_predicates),
                model_id = cursor_official_model_id_sql(),
                fresh_input = cursor_official_fresh_input_sql(),
            );
            let mut official_series_query =
                sqlx::query(&official_series_sql).bind(series_window_start);
            if let Some(end_ms) = end_ms {
                official_series_query = official_series_query.bind(end_ms);
            }
            let official_rows = official_series_query.fetch_all(&self.pool).await?;
            for row in official_rows {
                if series_covers_range {
                    series_totals.add_row(&row)?;
                }
                let bucket_start_ms: i64 = row.try_get("bucket_start_ms")?;
                let model_id: String = row.try_get("normalized_model_id")?;
                let model = ModelTokenUsage {
                    model_hash: None,
                    model_id: model_id.clone(),
                    display_name: model_id,
                    llm_calls: non_negative(row.try_get("llm_calls")?),
                    input_tokens: non_negative(row.try_get("input_tokens")?),
                    cache_read_tokens: non_negative(row.try_get("cache_read_tokens")?),
                    cache_write_tokens: non_negative(row.try_get("cache_write_tokens")?),
                    output_tokens: non_negative(row.try_get("output_tokens")?),
                    pricing_tier: None,
                    cache_write_1h_tokens: 0,
                };
                merge_bucket_model(&mut recorded, bucket_start_ms, model);
            }
        }

        let metrics = fallback_metrics.unwrap_or_else(|| series_totals.into_metrics());
        let token_usage_series = (0..bucket_count)
            .map(|offset| series_start_ms.saturating_add(offset.saturating_mul(bucket_ms)))
            .map(|bucket_start_ms| {
                recorded
                    .remove(&bucket_start_ms)
                    .unwrap_or(TokenUsageBucket {
                        bucket_start_ms,
                        ..TokenUsageBucket::default()
                    })
            })
            .collect();

        Ok(Overview {
            metrics,
            token_usage_granularity,
            token_usage_series,
        })
    }
}

/// 表里最早一条调用的时间；空表时 0（等价于"不设下界"）。
///
/// 只有"只给了上界"这一种请求需要它：`SELECT MIN(created_at_ms)` 走 `llm_calls_created`，
/// 是一次索引定位而不是全表扫。
async fn earliest_call_ms(pool: &sqlx::SqlitePool) -> Result<i64> {
    Ok(
        sqlx::query_scalar::<_, Option<i64>>("SELECT MIN(created_at_ms) FROM llm_calls")
            .fetch_one(pool)
            .await?
            .unwrap_or(0),
    )
}

/// 合计的时间/模型谓词：只在真有边界时才出现。
///
/// `created_at_ms >= ? AND created_at_ms < ?` 对 `llm_calls_created` 是可 sarg 的范围条件；
/// 模型筛选只在请求真的带了筛选时才拼。两者都缺时谓词表为空，SQL 里连 `WHERE` 都不出现
/// ——合计要读整行，绑一个覆盖全表的宽区间反而会把计划推成"索引 + 回表"。
fn aggregate_predicates(
    has_range: bool,
    has_model_filter: bool,
    has_client_filter: bool,
) -> Vec<&'static str> {
    let mut predicates: Vec<&'static str> = Vec::new();
    if has_range {
        predicates.push("created_at_ms >= ? AND created_at_ms < ?");
    }
    if has_model_filter {
        predicates.push("model_hash IN (SELECT value FROM json_each(?))");
    }
    if has_client_filter {
        predicates.push("client_source IN (SELECT value FROM json_each(?))");
    }
    predicates
}

fn cursor_official_predicates(has_start: bool, has_end: bool) -> Vec<&'static str> {
    let mut predicates = vec!["route = 'cursor_official'"];
    if has_start {
        predicates.push("received_at_ms >= ?");
    }
    if has_end {
        predicates.push("received_at_ms < ?");
    }
    predicates
}

/// 把谓词拼成 ` WHERE a AND b`；没有谓词时返回空串。
fn where_clause(predicates: &[&str]) -> String {
    if predicates.is_empty() {
        String::new()
    } else {
        format!(" WHERE {}", predicates.join(" AND "))
    }
}

fn token_usage_buckets(
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    requested_bucket_ms: Option<i64>,
    tz_offset_ms: i64,
) -> (TokenUsageGranularity, i64, i64, i64) {
    if let (Some(start_ms), Some(end_ms)) = (start_ms, end_ms) {
        let duration_ms = end_ms.saturating_sub(start_ms).max(1);
        let explicit_bucket_ms = requested_bucket_ms.filter(|bucket_ms| *bucket_ms >= MINUTE_MS);
        let bucket_ms = explicit_bucket_ms.unwrap_or({
            if duration_ms <= HOUR_MS {
                MINUTE_MS
            } else if duration_ms <= MAX_RANGE_BUCKETS * HOUR_MS {
                HOUR_MS
            } else {
                DAY_MS
            }
        });
        let granularity = if bucket_ms < HOUR_MS {
            TokenUsageGranularity::Minute
        } else if bucket_ms < DAY_MS {
            TokenUsageGranularity::Hour
        } else {
            TokenUsageGranularity::Day
        };
        let max_buckets = if explicit_bucket_ms.is_some() {
            MAX_EXPLICIT_BUCKETS
        } else {
            MAX_RANGE_BUCKETS
        };
        let effective_tz = if bucket_ms >= DAY_MS { tz_offset_ms } else { 0 };
        let last_bucket_ms = end_ms
            .saturating_sub(1)
            .saturating_add(effective_tz)
            .div_euclid(bucket_ms)
            * bucket_ms
            - effective_tz;
        let first_bucket_ms =
            start_ms.saturating_add(effective_tz).div_euclid(bucket_ms) * bucket_ms - effective_tz;
        let bucket_count =
            ((last_bucket_ms - first_bucket_ms).div_euclid(bucket_ms) + 1).clamp(1, max_buckets);
        let series_start_ms =
            last_bucket_ms.saturating_sub((bucket_count - 1).saturating_mul(bucket_ms));
        return (granularity, bucket_ms, series_start_ms, bucket_count);
    }

    let now_shifted = Utc::now().timestamp_millis().saturating_add(tz_offset_ms);
    let today_start_ms = now_shifted.div_euclid(DAY_MS) * DAY_MS - tz_offset_ms;
    let series_start_ms = today_start_ms.saturating_sub(
        i64::try_from(OVERVIEW_DAYS - 1)
            .unwrap_or(0)
            .saturating_mul(DAY_MS),
    );
    (
        TokenUsageGranularity::Day,
        DAY_MS,
        series_start_ms,
        i64::try_from(OVERVIEW_DAYS).unwrap_or(0),
    )
}

fn fresh_input_sql() -> &'static str {
    "CASE
        WHEN request_type = 'anthropic' THEN MAX(0, COALESCE(input_tokens, 0))
        ELSE MAX(0, COALESCE(input_tokens, 0)
            - COALESCE(cache_read_tokens, 0)
            - COALESCE(cache_write_tokens, 0))
     END"
}

fn cursor_official_fresh_input_sql() -> &'static str {
    "MAX(0, COALESCE(input_tokens, 0)
        - COALESCE(cache_read_tokens, 0)
        - COALESCE(cache_write_tokens, 0))"
}

/// 与 `control/service/calls.rs::official_model_id` 保持一致，避免调用页与概览页
/// 对 `auto` / 空模型名的展示与定价键名出现分叉。
fn cursor_official_model_id_sql() -> &'static str {
    "CASE
        WHEN TRIM(COALESCE(model_id, '')) = '' THEN 'Cursor'
        WHEN TRIM(model_id) = 'default' THEN 'auto'
        ELSE TRIM(model_id)
     END"
}

fn build_metrics(
    raw_llm_calls: i64,
    raw_successful_calls: i64,
    raw_failed_calls: i64,
    raw_input_tokens: i64,
    raw_cache_read_tokens: i64,
    raw_cache_write_tokens: i64,
    raw_output_tokens: i64,
) -> OverviewMetrics {
    let input_tokens = non_negative(raw_input_tokens);
    let cache_read_tokens = non_negative(raw_cache_read_tokens);
    let cache_write_tokens = non_negative(raw_cache_write_tokens);
    let output_tokens = non_negative(raw_output_tokens);
    let prompt_tokens = saturating_sum(&[input_tokens, cache_read_tokens, cache_write_tokens]);
    OverviewMetrics {
        llm_calls: non_negative(raw_llm_calls),
        successful_calls: non_negative(raw_successful_calls),
        failed_calls: non_negative(raw_failed_calls),
        token_usage: prompt_tokens.saturating_add(output_tokens),
        prompt_tokens,
        input_tokens,
        cache_read_tokens,
        cache_write_tokens,
        output_tokens,
    }
}

fn non_negative(value: i64) -> i64 {
    value.max(0)
}

fn saturating_sum(values: &[i64]) -> i64 {
    values
        .iter()
        .fold(0_i64, |total, value| total.saturating_add(*value))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::ModelTokenUsage;

    const HOUR_MS: i64 = 60 * 60 * 1_000;
    /// 2026-01-01T00:00:00Z：整点对齐，桶边界可以直接手算。
    const START_MS: i64 = 1_767_225_600_000;

    async fn temp_store() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("test.db").display());
        let store = Store::connect(&url).await.unwrap();
        (directory, store)
    }

    /// 直接写一行调用记录：分桶聚合读的是 `llm_calls` 的时间戳、状态、身份与用量，
    /// 测试必须自己决定这些值，而不能用 `start_llm_call` 写入的当前时间。
    /// 非 Anthropic 请求的 `input_tokens` 口径是 `input - cache_read - cache_write`。
    #[allow(clippy::too_many_arguments)]
    async fn insert_call(
        store: &Store,
        call_id: &str,
        model_hash: Option<&str>,
        model_id: &str,
        display_name: &str,
        status: &str,
        created_at_ms: i64,
        tokens: (i64, i64, i64, i64),
    ) {
        let (input_tokens, cache_read_tokens, cache_write_tokens, output_tokens) = tokens;
        sqlx::query(
            "INSERT INTO llm_calls(
                call_id, run_id, conversation_id, provider_call_index, model_hash,
                provider_type, provider_url, request_type, request_url, model_id, display_name,
                status, created_at_ms, message_count, tool_count, detailed,
                input_tokens, cache_read_tokens, cache_write_tokens, output_tokens
            ) VALUES (?, 'run', 'conversation', 0, ?, 'openai-responses', 'https://example.test',
                      'openai-responses', 'https://example.test/v1/responses', ?, ?, ?, ?, 1, 0, 0, ?, ?, ?, ?)",
        )
        .bind(call_id)
        .bind(model_hash)
        .bind(model_id)
        .bind(display_name)
        .bind(status)
        .bind(created_at_ms)
        .bind(input_tokens)
        .bind(cache_read_tokens)
        .bind(cache_write_tokens)
        .bind(output_tokens)
        .execute(store.pool())
        .await
        .unwrap();
    }

    fn model_usage<'a>(
        bucket: &'a TokenUsageBucket,
        model_hash: Option<&str>,
    ) -> &'a ModelTokenUsage {
        bucket
            .models
            .iter()
            .find(|model| model.model_hash.as_deref() == model_hash)
            .expect("bucket must contain the model group")
    }

    /// 一个桶里两个模型各自保留自己的用量，父桶的合计恰好等于这些分组之和。
    #[tokio::test]
    async fn a_bucket_keeps_each_models_tokens_separate_and_sums_them_for_the_total() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-deepseek",
            Some("aaaa"),
            "deepseek-v4.1-flash",
            "DeepSeek V4.1 Flash",
            "completed",
            START_MS + 60_000,
            (1_000, 800, 100, 50),
        )
        .await;
        insert_call(
            &store,
            "call-gpt",
            Some("bbbb"),
            "gpt-5",
            "GPT-5",
            "completed",
            START_MS + 120_000,
            (2_000, 0, 0, 200),
        )
        .await;

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + 2 * HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        let bucket = &overview.token_usage_series[0];
        assert_eq!(bucket.bucket_start_ms, START_MS);
        assert_eq!(bucket.models.len(), 2);
        assert_eq!(bucket.input_tokens, 100 + 2_000);
        assert_eq!(bucket.cache_read_tokens, 800);
        assert_eq!(bucket.cache_write_tokens, 100);
        assert_eq!(bucket.output_tokens, 250);

        let deepseek = model_usage(bucket, Some("aaaa"));
        assert_eq!(deepseek.model_id, "deepseek-v4.1-flash");
        assert_eq!(deepseek.display_name, "DeepSeek V4.1 Flash");
        assert_eq!(deepseek.llm_calls, 1);
        assert_eq!(deepseek.input_tokens, 100);
        assert_eq!(deepseek.cache_read_tokens, 800);
        assert_eq!(deepseek.cache_write_tokens, 100);
        assert_eq!(deepseek.output_tokens, 50);

        let gpt = model_usage(bucket, Some("bbbb"));
        assert_eq!(gpt.model_id, "gpt-5");
        assert_eq!(gpt.display_name, "GPT-5");
        assert_eq!(gpt.llm_calls, 1);
        assert_eq!(gpt.input_tokens, 2_000);
        assert_eq!(gpt.cache_read_tokens, 0);
        assert_eq!(gpt.output_tokens, 200);

        // 范围里没有数据的桶照旧是零，且不编造任何模型分组。
        let empty = &overview.token_usage_series[1];
        assert_eq!(empty.bucket_start_ms, START_MS + HOUR_MS);
        assert!(empty.models.is_empty());
        assert_eq!(empty.input_tokens, 0);
    }

    /// 删除模型后历史调用的 `model_hash` 会被清成 NULL（见 `delete_model`）。
    /// 这些行自成一组，身份保持未知：绝不按 `model_id` 或名字猜它是哪个模型。
    #[tokio::test]
    async fn calls_without_a_model_hash_stay_an_unpriced_group_of_their_own() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-named",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "completed",
            START_MS + 60_000,
            (2_000, 0, 0, 200),
        )
        .await;
        insert_call(
            &store,
            "call-unknown",
            None,
            "deleted-model",
            "Deleted Model",
            "completed",
            START_MS + 120_000,
            (1_000, 0, 0, 100),
        )
        .await;

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        let bucket = &overview.token_usage_series[0];
        assert_eq!(bucket.models.len(), 2);
        let unknown = model_usage(bucket, None);
        assert_eq!(unknown.model_id, "deleted-model");
        assert_eq!(unknown.display_name, "Deleted Model");
        assert_eq!(unknown.llm_calls, 1);
        assert_eq!(unknown.input_tokens, 1_000);
        assert_eq!(unknown.output_tokens, 100);
        assert_eq!(bucket.input_tokens, 3_000);
    }

    /// 同一个稳定哈希 + 同一个 `model_id` 在桶里只给一行：改过名字的模型不会因为
    /// 历史名字被拆开，分组标签是数据库里确定的那个名字。
    #[tokio::test]
    async fn one_group_reports_a_single_label_for_a_renamed_model() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-before-rename",
            Some("aaaa"),
            "gpt-5",
            "Old Name",
            "completed",
            START_MS + 60_000,
            (1_000, 800, 100, 50),
        )
        .await;
        insert_call(
            &store,
            "call-after-rename",
            Some("aaaa"),
            "gpt-5",
            "Zeta Name",
            "completed",
            START_MS + 120_000,
            (2_000, 0, 0, 200),
        )
        .await;

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        let bucket = &overview.token_usage_series[0];
        assert_eq!(bucket.models.len(), 1);
        let group = model_usage(bucket, Some("aaaa"));
        assert_eq!(group.display_name, "Zeta Name");
        assert_eq!(group.llm_calls, 2);
        assert_eq!(group.input_tokens, 2_100);
        assert_eq!(group.output_tokens, 250);
    }

    /// 同一个模型的 `model_id` 跟着厂商改名后分成两组，但两组带着同一个稳定哈希，
    /// 价格按哈希找得到，历史用量不会被改名吞掉。
    #[tokio::test]
    async fn a_changed_model_id_keeps_the_stable_hash_for_pricing() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-old-id",
            Some("aaaa"),
            "deepseek-v4.1-flash",
            "DeepSeek V4.1 Flash",
            "completed",
            START_MS + 60_000,
            (1_000, 800, 100, 50),
        )
        .await;
        insert_call(
            &store,
            "call-new-id",
            Some("aaaa"),
            "deepseek-v4.1-flash-0324",
            "DeepSeek V4.1 Flash 0324",
            "completed",
            START_MS + 120_000,
            (2_000, 0, 0, 200),
        )
        .await;

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        let bucket = &overview.token_usage_series[0];
        assert_eq!(bucket.models.len(), 2);
        for model in &bucket.models {
            assert_eq!(model.model_hash.as_deref(), Some("aaaa"));
        }
        assert_eq!(
            model_usage(bucket, Some("aaaa")).model_id,
            "deepseek-v4.1-flash"
        );
        assert_eq!(bucket.input_tokens, 2_100);
        assert_eq!(bucket.models[0].input_tokens, 100);
        assert_eq!(bucket.models[1].input_tokens, 2_000);
    }

    /// 时间范围与模型筛选照旧生效：范围外、筛选外、以及没有哈希的行都不进桶。
    #[tokio::test]
    async fn buckets_honor_the_requested_range_and_model_filter() {
        let (_directory, store) = temp_store().await;
        for (call_id, model_hash, created_at_ms) in [
            ("call-before", Some("aaaa"), START_MS - 600_000),
            ("call-inside", Some("aaaa"), START_MS + 600_000),
            ("call-other-model", Some("bbbb"), START_MS + 900_000),
            ("call-unpriced", None, START_MS + 1_200_000),
            ("call-after", Some("aaaa"), START_MS + 2 * HOUR_MS),
        ] {
            insert_call(
                &store,
                call_id,
                model_hash,
                "gpt-5",
                "GPT-5",
                "completed",
                created_at_ms,
                (1_000, 0, 0, 100),
            )
            .await;
        }

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                Some(r#"["aaaa"]"#),
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        assert_eq!(overview.metrics.llm_calls, 1);
        assert_eq!(overview.metrics.input_tokens, 1_000);
        assert_eq!(overview.token_usage_series.len(), 1);
        let bucket = &overview.token_usage_series[0];
        assert_eq!(bucket.models.len(), 1);
        assert_eq!(bucket.input_tokens, 1_000);
        assert_eq!(model_usage(bucket, Some("aaaa")).llm_calls, 1);
    }

    /// 桶里的调用次数与总体口径一致：还在跑的调用不算数；用量合计不做状态过滤，
    /// 仍然是范围内全部行（包含刚跑了但还没收尾的调用）的和。
    #[tokio::test]
    async fn bucket_call_counts_ignore_still_running_calls_while_tokens_sum_every_row() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-completed",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "completed",
            START_MS + 60_000,
            (1_000, 800, 100, 50),
        )
        .await;
        insert_call(
            &store,
            "call-running",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "running",
            START_MS + 120_000,
            (300, 100, 0, 5),
        )
        .await;

        let overview = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();

        let bucket = &overview.token_usage_series[0];
        let group = model_usage(bucket, Some("aaaa"));
        assert_eq!(group.llm_calls, 1);
        assert_eq!(group.input_tokens, 100 + 200);
        assert_eq!(group.cache_read_tokens, 900);
        assert_eq!(group.output_tokens, 55);
        assert_eq!(overview.metrics.llm_calls, 1);
        assert_eq!(overview.metrics.input_tokens, 300);
    }

    /// 不带区间的概览（桌面端默认的全局刷新）不再全表扫 `llm_calls`，但合计的口径
    /// 保持"全部历史"：调用列表用这个计数显示"共 N 条"，把它缩成序列窗口会让那句
    /// 文案在大库上少算；一年窗口是分桶序列自己的口径。
    #[tokio::test]
    async fn overview_without_a_range_counts_all_history_while_the_series_covers_the_window() {
        let (_directory, store) = temp_store().await;
        let now = crate::store::now_ms();
        insert_call(
            &store,
            "call-in-window",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "completed",
            now - 24 * HOUR_MS,
            (1_000, 0, 0, 100),
        )
        .await;
        insert_call(
            &store,
            "call-before-window",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "completed",
            now - (OVERVIEW_DAYS as i64 + 35) * 24 * HOUR_MS,
            (7_000, 0, 0, 700),
        )
        .await;

        let overview = store.overview(None, None, None, None).await.unwrap();

        assert_eq!(overview.metrics.llm_calls, 2, "无区间的合计仍然是全部历史");
        assert_eq!(overview.metrics.input_tokens, 8_000);
        assert_eq!(overview.metrics.output_tokens, 800);
        assert_eq!(
            overview.token_usage_series.len(),
            OVERVIEW_DAYS as usize,
            "默认序列仍然是最近一年"
        );
        let series_calls: i64 = overview
            .token_usage_series
            .iter()
            .map(|bucket| {
                bucket
                    .models
                    .iter()
                    .map(|model| model.llm_calls)
                    .sum::<i64>()
            })
            .sum();
        assert_eq!(series_calls, 1, "窗口之外的历史调用不进序列");
    }

    /// 谓词只在真有边界/筛选时出现：默认路径（两端都不给、无模型筛选）连 `WHERE` 的时间
    /// 条件都没有。
    ///
    /// 这是刻意选择而不是漏改：合计要读整行，20 万行下绑一个"覆盖全表"的宽区间会把计划
    /// 从顺序扫推成"索引 + 回表"（实测 13.2ms vs 8.2ms）。
    #[test]
    fn aggregate_predicates_appear_only_when_they_can_be_sarged() {
        assert_eq!(
            aggregate_predicates(false, false, false),
            Vec::<&str>::new()
        );
        assert_eq!(where_clause(&aggregate_predicates(false, false, false)), "");

        assert!(aggregate_predicates(true, false, false)[0].starts_with("created_at_ms >= ?"));
        assert!(aggregate_predicates(true, true, false)[1].starts_with("model_hash IN"));
        assert_eq!(aggregate_predicates(true, true, false).len(), 2);
    }

    /// 时间条件必须真的落到 `llm_calls_created` 上（有人把可选区间写回 `? IS NULL OR …`
    /// 时计划会退回全表扫），而默认路径反过来：没有区间就不许出现时间条件。
    #[tokio::test]
    async fn the_aggregate_uses_the_created_at_index_only_when_a_range_is_given() {
        let (_directory, store) = temp_store().await;

        let ranged_sql = format!(
            "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(status != 'running'), 0) FROM llm_calls{}",
            where_clause(&aggregate_predicates(true, false, false))
        );
        let ranged = sqlx::query(&ranged_sql).bind(START_MS).bind(i64::MAX);
        let ranged_plan = ranged
            .fetch_all(store.pool())
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get::<String, _>("detail").unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            ranged_plan.contains("llm_calls_created"),
            "给了区间就必须走 created_at_ms 索引：{ranged_plan}"
        );

        let default_sql = format!(
            "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(status != 'running'), 0) FROM llm_calls{}",
            where_clause(&aggregate_predicates(false, false, false))
        );
        let default_plan = sqlx::query(&default_sql)
            .fetch_all(store.pool())
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get::<String, _>("detail").unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            default_plan.contains("SCAN llm_calls"),
            "无区间时按顺序扫：{default_plan}"
        );
        assert!(
            !default_plan.contains("llm_calls_created"),
            "无区间时不许绑时间条件（绑了会变成索引 + 回表，实测更慢）：{default_plan}"
        );
    }

    /// 当有界区间与分桶序列完全重合（单次扫表合出 metrics 与 series）时，成功/异常/运行中
    /// 与 Token 合计仍与独立查询保持完全一致；超过桶数上限被截断时则由合表查询负责全区间合计。
    #[tokio::test]
    async fn single_scan_metrics_match_mixed_statuses_and_respect_truncated_ranges() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "call-ok",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "completed",
            START_MS + 60_000,
            (1_000, 0, 0, 100),
        )
        .await;
        insert_call(
            &store,
            "call-err",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "error",
            START_MS + 2 * 60_000,
            (500, 0, 0, 0),
        )
        .await;
        insert_call(
            &store,
            "call-run",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "running",
            START_MS + 3 * 60_000,
            (200, 0, 0, 0),
        )
        .await;
        // 再放一条落在 70 天前的数据，用于测试超出 MAX_RANGE_BUCKETS(60) 截断时的合计口径。
        let long_ago = START_MS - 70 * 24 * HOUR_MS;
        insert_call(
            &store,
            "call-old",
            Some("aaaa"),
            "gpt-5",
            "GPT-5",
            "failed",
            long_ago + 60_000,
            (4_000, 0, 0, 400),
        )
        .await;

        let covered = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();
        assert_eq!(covered.metrics.llm_calls, 2);
        assert_eq!(covered.metrics.successful_calls, 1);
        assert_eq!(covered.metrics.failed_calls, 1);
        assert_eq!(covered.metrics.input_tokens, 1_700);
        assert_eq!(covered.metrics.output_tokens, 100);

        let truncated = store
            .overview(Some(long_ago), Some(START_MS + HOUR_MS), None, None)
            .await
            .unwrap();
        assert_eq!(
            truncated.token_usage_series.len(),
            MAX_RANGE_BUCKETS as usize
        );
        assert_eq!(truncated.metrics.llm_calls, 3);
        assert_eq!(truncated.metrics.successful_calls, 1);
        assert_eq!(truncated.metrics.failed_calls, 2);
        assert_eq!(truncated.metrics.input_tokens, 5_700);
        assert_eq!(truncated.metrics.output_tokens, 500);
    }

    #[allow(clippy::too_many_arguments)]
    async fn insert_cursor_trace(
        store: &Store,
        request_id: &str,
        route: &str,
        model_id: Option<&str>,
        status: &str,
        received_at_ms: i64,
        tokens: (i64, i64, i64, i64),
    ) {
        let (input_tokens, cache_read_tokens, cache_write_tokens, output_tokens) = tokens;
        sqlx::query(
            "INSERT INTO cursor_run_traces(
                request_id, conversation_id, route, model_id, status, received_at_ms,
                input_tokens, cache_read_tokens, cache_write_tokens, output_tokens
             ) VALUES (?, 'conv', ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(request_id)
        .bind(route)
        .bind(model_id)
        .bind(status)
        .bind(received_at_ms)
        .bind(input_tokens)
        .bind(cache_read_tokens)
        .bind(cache_write_tokens)
        .bind(output_tokens)
        .execute(store.pool())
        .await
        .unwrap();
    }

    /// Cursor / Grok 官方透传记录也参与首页概览：
    /// - `"default"` 与调用页一致归一化为 `"auto"`，并扣除缓存拆分净输入；
    /// - `local_byok` 的 `cursor_run_traces` 绝不重复计入（本地用量已在 `llm_calls`）；
    /// - 显式传 `model_hashes` 筛选时排除没有哈希的官方模型；
    /// - 无区间与超范围截断时 `fallback_metrics` 同样纳入 `cursor_official`。
    #[tokio::test]
    async fn overview_merges_cursor_official_traces_without_double_counting_local_byok() {
        let (_directory, store) = temp_store().await;
        insert_call(
            &store,
            "byok-call",
            Some("aaaa"),
            "deepseek-v4.1-flash",
            "DeepSeek V4.1 Flash",
            "completed",
            START_MS + 60_000,
            (1_000, 200, 0, 100),
        )
        .await;
        // 同一请求在 `local_byok` 下也会有 trace 行，不能再算一遍。
        insert_cursor_trace(
            &store,
            "cursor-local-trace",
            "local_byok",
            Some("auto"),
            "completed",
            START_MS + 60_000,
            (9_999, 999, 0, 999),
        )
        .await;
        insert_cursor_trace(
            &store,
            "cursor-official-auto",
            "cursor_official",
            Some("default"),
            "completed",
            START_MS + 120_000,
            (10_000, 6_000, 1_000, 400),
        )
        .await;
        insert_cursor_trace(
            &store,
            "cursor-official-err",
            "cursor_official",
            Some("grok-4.7"),
            "error",
            START_MS + 180_000,
            (500, 0, 0, 0),
        )
        .await;

        let covered = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                None,
                Some(HOUR_MS),
            )
            .await
            .unwrap();
        assert_eq!(covered.metrics.llm_calls, 3);
        assert_eq!(covered.metrics.successful_calls, 2);
        assert_eq!(covered.metrics.failed_calls, 1);
        assert_eq!(covered.metrics.input_tokens, 800 + 3_000 + 500);
        assert_eq!(covered.metrics.cache_read_tokens, 200 + 6_000);
        assert_eq!(covered.metrics.cache_write_tokens, 1_000);
        assert_eq!(covered.metrics.output_tokens, 100 + 400);

        let bucket = &covered.token_usage_series[0];
        let auto_row = bucket
            .models
            .iter()
            .find(|model| model.model_hash.is_none() && model.model_id == "auto")
            .expect("Cursor default 模型应归一化为 auto 进桶");
        assert_eq!(auto_row.llm_calls, 1);
        assert_eq!(auto_row.input_tokens, 3_000);
        assert_eq!(auto_row.cache_read_tokens, 6_000);
        assert_eq!(auto_row.cache_write_tokens, 1_000);
        assert_eq!(auto_row.output_tokens, 400);

        // 指定 model_hashes 筛选时，无哈希的 cursor_official 不混入结果。
        let filtered = store
            .overview(
                Some(START_MS),
                Some(START_MS + HOUR_MS),
                Some(r#"["aaaa"]"#),
                Some(HOUR_MS),
            )
            .await
            .unwrap();
        assert_eq!(filtered.metrics.llm_calls, 1);
        assert_eq!(filtered.metrics.input_tokens, 800);

        // 70 天前再放一条官方调用，校验 fallback_metrics 口径。
        let long_ago = START_MS - 70 * 24 * HOUR_MS;
        insert_cursor_trace(
            &store,
            "cursor-official-old",
            "cursor_official",
            Some("composer-2.5"),
            "completed",
            long_ago + 60_000,
            (2_000, 500, 0, 50),
        )
        .await;
        let all_history = store.overview(None, None, None, None).await.unwrap();
        assert_eq!(all_history.metrics.llm_calls, 4);
        assert_eq!(all_history.metrics.input_tokens, 800 + 3_000 + 500 + 1_500);
        assert_eq!(all_history.metrics.cache_read_tokens, 200 + 6_000 + 500);
        assert_eq!(all_history.metrics.output_tokens, 100 + 400 + 50);
    }

    #[tokio::test]
    async fn cursor_official_aggregate_uses_route_received_index() {
        let (_directory, store) = temp_store().await;
        let sql = format!(
            "EXPLAIN QUERY PLAN SELECT COALESCE(SUM(status != 'running'), 0) FROM cursor_run_traces{}",
            where_clause(&cursor_official_predicates(true, true))
        );
        let plan = sqlx::query(&sql)
            .bind(START_MS)
            .bind(START_MS + HOUR_MS)
            .fetch_all(store.pool())
            .await
            .unwrap()
            .iter()
            .map(|row| row.try_get::<String, _>("detail").unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            plan.contains("cursor_run_traces_route_received"),
            "cursor_official 聚合必须命中 route + received_at_ms 复合索引：{plan}"
        );
    }

    #[tokio::test]
    async fn overview_tags_byok_codex_fast_and_long_context_tiers() {
        let (_dir, store) = temp_store().await;
        let ts = 1_790_000_000_000_i64;
        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose, fast) VALUES ('fast-1', 'r1', 'c1', 1, 'codex', 'local_byok', 'responses', \
             'openai', 'https://api.openai.com', 'https://api.openai.com/v1/responses', \
             'gpt-6.3-astra', 'GPT-6.3 Astra', 'completed', ?, 300000, 100, 0, 0, 1, 0, 0, 'chat', 1)",
        )
        .bind(ts)
        .execute(store.pool())
        .await
        .unwrap();

        let overview = store
            .overview(Some(ts - HOUR_MS), Some(ts + HOUR_MS), None, Some(HOUR_MS))
            .await
            .unwrap();
        let entry = overview
            .token_usage_series
            .iter()
            .flat_map(|bucket| bucket.models.iter())
            .find(|model| model.model_id == "gpt-6.3-astra")
            .unwrap();
        assert_eq!(entry.pricing_tier.as_deref(), Some("fast,long_context"));
    }

    #[tokio::test]
    async fn overview_tz_buckets_local_days_accurately() {
        let directory = tempfile::tempdir().unwrap();
        let url = format!("sqlite://{}", directory.path().join("tz.db").display());
        let store = Store::connect(&url).await.unwrap();
        let tz_plus8 = 8 * HOUR_MS;
        // 北京时间 2026-10-19 01:00（UTC 为 2026-10-18 17:00）
        let ts = 1_792_342_800_000i64;
        let cst_day_start = 1_792_339_200_000i64;
        let cst_day_end = cst_day_start + DAY_MS;

        sqlx::query(
            "INSERT INTO llm_calls(call_id, run_id, conversation_id, provider_call_index, \
             client_source, route, request_type, provider_type, provider_url, request_url, \
             model_id, display_name, status, created_at_ms, input_tokens, output_tokens, \
             cache_read_tokens, cache_write_tokens, message_count, tool_count, detailed, \
             purpose, fast) VALUES ('tz-1', 'r1', 'c1', 1, 'codex', 'local_byok', 'anthropic', \
             'openai', 'https://api.openai.com', 'https://api.openai.com/v1/messages', \
             'gpt-6.3-astra', 'GPT-6.3 Astra', 'completed', ?, 100, 50, 0, 0, 1, 0, 0, 'chat', 0)",
        )
        .bind(ts)
        .execute(store.pool())
        .await
        .unwrap();

        let local_day = store
            .overview_tz(
                Some(cst_day_start),
                Some(cst_day_end),
                None,
                Some(DAY_MS),
                tz_plus8,
            )
            .await
            .unwrap();
        assert_eq!(local_day.metrics.token_usage, 150);
        assert_eq!(local_day.token_usage_series.len(), 1);
        assert_eq!(
            local_day.token_usage_series[0].bucket_start_ms,
            cst_day_start
        );
        assert_eq!(local_day.token_usage_series[0].input_tokens, 100);
    }
}
