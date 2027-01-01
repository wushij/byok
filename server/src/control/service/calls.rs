//! 控制面的调用域：概览、调用列表/详情与观测设置。

use base64::{engine::general_purpose::STANDARD, Engine};

use crate::{
    model::{CallClient, CursorRunTraceArtifact, CursorRunTraceSummary, LlmCallSummary, Overview},
    Error, Result,
};

use super::{
    CallDetail, CallSummary, ControlService, CursorTraceArtifactDetail, CursorTraceDetail,
    ObservabilitySettings,
};

const HARNESS_CLIENTS: [CallClient; 3] =
    [CallClient::Cursor, CallClient::Claude, CallClient::Codex];

impl ControlService {
    pub async fn overview(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
    ) -> Result<Overview> {
        self.overview_with_sources(start_ms, end_ms, model_hashes, bucket_ms, None)
            .await
    }

    pub async fn overview_with_sources(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
        sources: Option<&str>,
    ) -> Result<Overview> {
        self.overview_with_sources_tz(start_ms, end_ms, model_hashes, bucket_ms, sources, 0)
            .await
    }

    pub async fn overview_with_sources_tz(
        &self,
        start_ms: Option<i64>,
        end_ms: Option<i64>,
        model_hashes: Option<&str>,
        bucket_ms: Option<i64>,
        sources: Option<&str>,
        tz_offset_ms: i64,
    ) -> Result<Overview> {
        let settings = self.store.external_usage_settings().await?;
        let requested_sources: Option<Vec<String>> = sources.and_then(|raw| {
            let list: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty() && s != "all")
                .collect();
            (!list.is_empty()).then_some(list)
        });
        let include_all_byok = requested_sources
            .as_ref()
            .is_none_or(|list| list.iter().any(|s| s == "byok"));
        // 外部来源筛选 `codex` / `claude_code` 同时合入 BYOK 转发的 `llm_calls`（已通过消影去重），
        // 避免用户点击 Codex / Claude 图标时看不到经过本机网关转发的调用。
        let byok_clients: Vec<&str> = match &requested_sources {
            None => Vec::new(),
            Some(list) if include_all_byok => Vec::new(),
            Some(list) => {
                let mut mapped = Vec::new();
                for s in list {
                    match s.as_str() {
                        "codex" if !mapped.contains(&"codex") => mapped.push("codex"),
                        "claude_code" | "claude" if !mapped.contains(&"claude") => {
                            mapped.push("claude")
                        }
                        "cursor" | "grok_build" if !mapped.contains(&"cursor") => {
                            mapped.push("cursor")
                        }
                        _ => {}
                    }
                }
                mapped
            }
        };
        let include_cursor_official = include_all_byok
            || requested_sources
                .as_ref()
                .is_some_and(|list| list.iter().any(|s| s == "cursor" || s == "grok_build"));
        let client_sources_json = (!include_all_byok && !byok_clients.is_empty())
            .then(|| serde_json::to_string(&byok_clients).unwrap_or_else(|_| "[]".into()));
        let include_llm_calls = include_all_byok || !byok_clients.is_empty();
        let external_sources: Vec<String> = if model_hashes.is_some() || !settings.merges_external()
        {
            Vec::new()
        } else if let Some(list) = &requested_sources {
            list.iter()
                .filter_map(|s| match s.as_str() {
                    "byok" => None,
                    "claude" => Some("claude_code"),
                    other => Some(other),
                })
                .filter(|s| settings.enabled_sources.iter().any(|en| en == s))
                .map(str::to_owned)
                .collect()
        } else {
            settings.enabled_sources.clone()
        };

        let mut base = if include_llm_calls {
            self.store
                .overview_filtered(
                    start_ms,
                    end_ms,
                    model_hashes,
                    bucket_ms,
                    tz_offset_ms,
                    client_sources_json.as_deref(),
                    include_cursor_official,
                )
                .await?
        } else {
            let empty_series = self
                .store
                .overview_filtered(
                    start_ms,
                    end_ms,
                    Some("[]"),
                    bucket_ms,
                    tz_offset_ms,
                    None,
                    false,
                )
                .await?;
            Overview {
                metrics: crate::model::OverviewMetrics::default(),
                token_usage_granularity: empty_series.token_usage_granularity,
                token_usage_series: empty_series.token_usage_series,
            }
        };

        if !external_sources.is_empty() {
            // `store/overview.rs` 仅在 start_ms 与 end_ms 同时给出时才尊重自定义 `bucket_ms`，否则回退按本地自然日/粒度分桶。
            let has_full_range = start_ms.is_some() && end_ms.is_some();
            let step_ms = if has_full_range {
                bucket_ms.filter(|ms| *ms >= 60_000)
            } else {
                None
            }
            .unwrap_or(match base.token_usage_granularity {
                crate::model::TokenUsageGranularity::Minute => 60_000,
                crate::model::TokenUsageGranularity::Hour => 3_600_000,
                crate::model::TokenUsageGranularity::Day => 86_400_000,
            });
            let (ext_totals, mut ext_buckets) = self
                .store
                .external_overview_data_tz(
                    start_ms,
                    end_ms,
                    &external_sources,
                    step_ms,
                    tz_offset_ms,
                )
                .await?;
            let ext_metrics = ext_totals.into_metrics();
            base.metrics.llm_calls = base.metrics.llm_calls.saturating_add(ext_metrics.llm_calls);
            base.metrics.successful_calls = base
                .metrics
                .successful_calls
                .saturating_add(ext_metrics.successful_calls);
            base.metrics.failed_calls = base
                .metrics
                .failed_calls
                .saturating_add(ext_metrics.failed_calls);
            base.metrics.token_usage = base
                .metrics
                .token_usage
                .saturating_add(ext_metrics.token_usage);
            base.metrics.prompt_tokens = base
                .metrics
                .prompt_tokens
                .saturating_add(ext_metrics.prompt_tokens);
            base.metrics.input_tokens = base
                .metrics
                .input_tokens
                .saturating_add(ext_metrics.input_tokens);
            base.metrics.cache_read_tokens = base
                .metrics
                .cache_read_tokens
                .saturating_add(ext_metrics.cache_read_tokens);
            base.metrics.cache_write_tokens = base
                .metrics
                .cache_write_tokens
                .saturating_add(ext_metrics.cache_write_tokens);
            base.metrics.output_tokens = base
                .metrics
                .output_tokens
                .saturating_add(ext_metrics.output_tokens);

            for bucket in &mut base.token_usage_series {
                if let Some(ext) = ext_buckets.remove(&bucket.bucket_start_ms) {
                    bucket.input_tokens = bucket.input_tokens.saturating_add(ext.input_tokens);
                    bucket.cache_read_tokens = bucket
                        .cache_read_tokens
                        .saturating_add(ext.cache_read_tokens);
                    bucket.cache_write_tokens = bucket
                        .cache_write_tokens
                        .saturating_add(ext.cache_write_tokens);
                    bucket.output_tokens = bucket.output_tokens.saturating_add(ext.output_tokens);
                    for m in ext.models {
                        if let Some(existing) = bucket.models.iter_mut().find(|e| {
                            e.model_hash == m.model_hash
                                && e.model_id == m.model_id
                                && e.pricing_tier == m.pricing_tier
                        }) {
                            existing.llm_calls = existing.llm_calls.saturating_add(m.llm_calls);
                            existing.input_tokens =
                                existing.input_tokens.saturating_add(m.input_tokens);
                            existing.cache_read_tokens = existing
                                .cache_read_tokens
                                .saturating_add(m.cache_read_tokens);
                            existing.cache_write_tokens = existing
                                .cache_write_tokens
                                .saturating_add(m.cache_write_tokens);
                            existing.cache_write_1h_tokens = existing
                                .cache_write_1h_tokens
                                .saturating_add(m.cache_write_1h_tokens);
                            existing.output_tokens =
                                existing.output_tokens.saturating_add(m.output_tokens);
                        } else {
                            bucket.models.push(m);
                        }
                    }
                }
            }
        }
        Ok(base)
    }

    pub async fn calls(&self, limit: i64) -> Result<Vec<CallSummary>> {
        let mut calls = self
            .store
            .llm_calls(limit)
            .await?
            .into_iter()
            .map(|call| CallSummary::plain(call, "provider_llm"))
            .collect::<Vec<_>>();
        calls.extend(
            self.store
                .official_cursor_traces(limit)
                .await?
                .into_iter()
                .map(official_call),
        );
        calls.sort_by_key(|call| std::cmp::Reverse(call.call.created_at_ms));
        calls.truncate(limit.clamp(1, 500) as usize);
        Ok(calls)
    }

    /// 三端 Harness 诊断按客户端各取最近 `limit_per_client` 条，避免活跃端把其余端挤出视野。
    pub async fn calls_per_client(&self, limit_per_client: i64) -> Result<Vec<CallSummary>> {
        Ok(self
            .store
            .llm_calls_per_client(&HARNESS_CLIENTS, limit_per_client)
            .await?
            .into_iter()
            .map(|call| CallSummary::plain(call, "provider_llm"))
            .collect())
    }

    pub async fn call(&self, call_id: &str) -> Result<CallDetail> {
        if let Some(entry_id) = call_id.strip_prefix("ext:") {
            let entry = self
                .store
                .external_usage_entry(entry_id)
                .await?
                .ok_or_else(|| Error::RunNotFound(format!("call {call_id}")))?;
            return Ok(CallDetail {
                call: CallSummary {
                    call: entry.call,
                    call_kind: "session_log",
                    pricing_model: entry.pricing_model,
                    input_token_semantics: entry.input_token_semantics,
                    service_tier: entry.service_tier,
                    pricing_tier: entry.pricing_tier,
                    cache_write_1h_tokens: Some(entry.cache_write_1h_tokens),
                },
                request: None,
                response_chunks: Vec::new(),
                cursor_trace: None,
                truncated: false,
                compaction: None,
            });
        }
        if let Some(call) = self.store.llm_call(call_id).await? {
            let cursor_trace = self.cursor_trace_detail(&call.run_id).await?;
            let trace_truncated = cursor_trace.as_ref().is_some_and(|trace| trace.truncated);
            let (response_chunks, chunks_truncated) = clip_to_budget(
                self.store.llm_call_chunks(call_id).await?,
                CALL_DETAIL_BUDGET,
                |chunk| chunk.data.len(),
            );
            // 这个 run 触发过压缩：详情里要说清楚，否则用户只会觉得"模型忘了前面的事"。
            let compaction = self
                .store
                .compaction_event_for_run(&call.run_id)
                .await
                .unwrap_or_else(|error| {
                    tracing::warn!(%error, "compaction event lookup failed");
                    None
                });
            return Ok(CallDetail {
                request: self.store.llm_call_request(call_id).await?,
                response_chunks,
                truncated: chunks_truncated || trace_truncated,
                call: CallSummary::plain(call, "provider_llm"),
                cursor_trace,
                compaction,
            });
        }
        let request_id = call_id.strip_prefix("cursor:").unwrap_or(call_id);
        let trace = self
            .store
            .cursor_trace(request_id)
            .await?
            .filter(|trace| trace.route == "cursor_official")
            .ok_or_else(|| Error::RunNotFound(format!("call {call_id}")))?;
        let cursor_trace = self.cursor_trace_detail_from(trace.clone()).await?;
        Ok(CallDetail {
            call: official_call(trace),
            request: None,
            response_chunks: Vec::new(),
            truncated: cursor_trace.truncated,
            cursor_trace: Some(cursor_trace),
            compaction: None,
        })
    }

    async fn cursor_trace_detail(&self, request_id: &str) -> Result<Option<CursorTraceDetail>> {
        let Some(trace) = self.store.cursor_trace(request_id).await? else {
            return Ok(None);
        };
        Ok(Some(self.cursor_trace_detail_from(trace).await?))
    }

    async fn cursor_trace_detail_from(
        &self,
        trace: CursorRunTraceSummary,
    ) -> Result<CursorTraceDetail> {
        let (artifacts, truncated) = clip_to_budget(
            self.store.cursor_trace_artifacts(&trace.request_id).await?,
            CALL_DETAIL_BUDGET,
            |artifact| artifact.data.len(),
        );
        Ok(CursorTraceDetail {
            trace,
            artifacts: artifacts.into_iter().map(cursor_artifact).collect(),
            truncated,
        })
    }

    pub async fn observability(&self) -> Result<ObservabilitySettings> {
        Ok(ObservabilitySettings {
            detailed: self.store.detailed_logging().await?,
        })
    }

    pub async fn set_observability(
        &self,
        settings: ObservabilitySettings,
    ) -> Result<ObservabilitySettings> {
        self.store.set_detailed_logging(settings.detailed).await?;
        Ok(settings)
    }
}

fn official_model_id(raw: Option<&str>) -> String {
    match raw.map(str::trim).filter(|value| !value.is_empty()) {
        // Cursor 客户端选择 Auto 模式时，协议上报的 model_id 为 "default"。
        Some("default") => "auto".into(),
        Some(value) => value.to_owned(),
        None => "Cursor".into(),
    }
}

fn official_call(trace: CursorRunTraceSummary) -> CallSummary {
    let model_id = official_model_id(trace.model_id.as_deref());
    let ttfb = trace
        .first_response_at_ms
        .map(|value| (value - trace.received_at_ms).max(0));
    let duration = trace
        .finished_at_ms
        .map(|value| (value - trace.received_at_ms).max(0));
    let error = trace.error_message.clone();
    CallSummary {
        call: LlmCallSummary {
            client_source: "cursor".into(),
            route: "cursor_official".into(),
            call_id: format!("cursor:{}", trace.request_id),
            run_id: trace.request_id.clone(),
            conversation_id: trace
                .conversation_id
                .clone()
                .unwrap_or_else(|| trace.request_id.clone()),
            provider_call_index: 0,
            model_hash: None,
            provider_type: "cursor-official".into(),
            provider_url: "https://api2.cursor.sh".into(),
            request_type: "cursor-run-sse".into(),
            request_url: "https://api2.cursor.sh/agent.v1.AgentService/RunSSE".into(),
            model_id: model_id.clone(),
            display_name: model_id,
            reasoning_effort: None,
            fast: None,
            status: trace.status.clone(),
            finish_reason: None,
            created_at_ms: trace.received_at_ms,
            request_started_at_ms: Some(trace.received_at_ms),
            response_headers_at_ms: trace.first_response_at_ms,
            first_event_at_ms: trace.first_response_at_ms,
            first_text_at_ms: None,
            first_valid_response_at_ms: None,
            finished_at_ms: trace.finished_at_ms,
            queue_ms: None,
            ttfb_ms: ttfb,
            ttft_ms: None,
            ttfr_ms: None,
            duration_ms: duration,
            // 与 `unified_calls_page` / `overview` 对齐：标记 semantics=2 时必须先扣减缓存读/写为净输入，避免前端双算缓存。
            input_tokens: trace.input_tokens.map(|input| {
                input
                    .saturating_sub(
                        trace
                            .cache_read_tokens
                            .unwrap_or(0)
                            .saturating_add(trace.cache_write_tokens.unwrap_or(0)),
                    )
                    .max(0)
            }),
            context_input_tokens: None,
            output_tokens: trace.output_tokens,
            total_tokens: trace.total_tokens,
            cache_read_tokens: trace.cache_read_tokens,
            cache_write_tokens: trace.cache_write_tokens,
            reasoning_tokens: trace.reasoning_tokens,
            usage: None,
            message_count: 0,
            tool_count: 0,
            request_bytes: Some(trace.request_bytes),
            response_bytes: trace.response_bytes,
            stream_event_count: trace.response_event_count,
            http_status: trace.http_status,
            error_kind: error.as_ref().map(|_| "cursor_official".into()),
            error_message: error,
            detailed: trace.request_bytes > 0 || trace.response_bytes > 0,
            purpose: "chat".into(),
        },
        call_kind: "cursor_official",
        pricing_model: None,
        input_token_semantics: Some(2),
        service_tier: None,
        pricing_tier: None,
        cache_write_1h_tokens: None,
    }
}

/// 一次调用详情响应的正文预算。
///
/// 详情页把响应原样读进内存：前端还要 `JSON.parse` + `JSON.stringify(…, null, 2)` 再交给
/// Monaco 建全文模型，服务端 serialize 一次也是同一量级。以前这里没有任何上限——单次请求
/// 的轨迹工件与响应分片全量取回，3 天保留窗口内的一次大请求就够让详情窗口在主线程上长
/// 时间无响应。闸门按"条数 + 总字节"两道，截断时在响应里标 `truncated`：用户至少知道看到
/// 的不是全部，而不是以为详情就这么点。
#[derive(Clone, Copy)]
struct DetailBudget {
    items: usize,
    bytes: usize,
}

/// 500 条、4 MiB 原始正文。base64 会放大 4/3，所以真实响应体在这个数的 1.34 倍以内；
/// 正文远超这个量级的调用，详情页本来也读不完。轨迹工件与响应分片各用一份预算，整个详情
/// 响应因此被限制在 8 MiB 正文（加一份请求体）以内。
const CALL_DETAIL_BUDGET: DetailBudget = DetailBudget {
    items: 500,
    bytes: 4 * 1024 * 1024,
};

/// 按预算截断正文列表，返回保留下来的部分与"是否截断过"。
///
/// 用原始字节而不是序列化后的长度：`data.len()` 已经在手里，而且放大倍数固定，不必为了
/// 量一遍再序列化一次。
fn clip_to_budget<T>(
    items: Vec<T>,
    budget: DetailBudget,
    length_of: impl Fn(&T) -> usize,
) -> (Vec<T>, bool) {
    let mut kept = Vec::new();
    let mut bytes = 0usize;
    for item in items {
        if kept.len() >= budget.items || bytes.saturating_add(length_of(&item)) > budget.bytes {
            return (kept, true);
        }
        bytes += length_of(&item);
        kept.push(item);
    }
    (kept, false)
}

fn cursor_artifact(artifact: CursorRunTraceArtifact) -> CursorTraceArtifactDetail {
    let byte_count = artifact.data.len();
    let (encoding, data) = match readable_utf8(&artifact.data) {
        Some(value) => ("utf8", value.into()),
        None => ("base64", STANDARD.encode(&artifact.data)),
    };
    CursorTraceArtifactDetail {
        seq: artifact.seq,
        artifact_type: artifact.artifact_type,
        source: artifact.source,
        metadata: artifact.metadata,
        created_at_ms: artifact.created_at_ms,
        byte_count,
        encoding,
        data,
    }
}

fn readable_utf8(data: &[u8]) -> Option<&str> {
    let value = std::str::from_utf8(data).ok()?;
    value
        .chars()
        .all(|character| !character.is_control() || matches!(character, '\n' | '\r' | '\t'))
        .then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_call_detail_budget_clips_the_body_and_reports_it() {
        let budget = DetailBudget {
            items: 3,
            bytes: 10,
        };

        // 没超预算：原样返回，不能谎报截断。
        let (kept, truncated) = clip_to_budget(vec![2, 3], budget, |size| *size as usize);
        assert_eq!(kept, vec![2, 3]);
        assert!(!truncated);

        // 条目闸门。
        let (kept, truncated) = clip_to_budget(vec![1, 1, 1, 1], budget, |size| *size as usize);
        assert_eq!(kept, vec![1, 1, 1]);
        assert!(truncated);

        // 字节闸门：一条超大的正文不能因为"排在第一"就整个塞进去。
        let (kept, truncated) = clip_to_budget(vec![1, 1, 9, 1], budget, |size| *size as usize);
        assert_eq!(kept, vec![1, 1]);
        assert!(truncated);

        // 第一条就超预算：回空列表也要标截断，页面才知道"不是没有正文"。
        let (kept, truncated) = clip_to_budget(vec![11], budget, |size| *size as usize);
        assert!(kept.is_empty());
        assert!(truncated);
    }

    /// 工件编码：可读 UTF-8 走 utf8，其余走 base64（审计 11/P3-7）。
    #[test]
    fn an_artifact_uses_utf8_only_when_it_is_readable_text() {
        let artifact = |data: Vec<u8>| CursorRunTraceArtifact {
            seq: 1,
            artifact_type: "response".into(),
            source: "upstream".into(),
            metadata: serde_json::json!({}),
            data,
            created_at_ms: 0,
        };

        let text = cursor_artifact(artifact(b"line one\nline two\ttabbed\r\n".to_vec()));
        assert_eq!(text.encoding, "utf8");
        assert!(text.data.starts_with("line one"));
        assert_eq!(text.byte_count, 26);

        // 二进制不是合法 UTF-8。
        let binary = cursor_artifact(artifact(vec![0xff, 0xfe, 0x00, 0x01]));
        assert_eq!(binary.encoding, "base64");
        assert_eq!(binary.data, STANDARD.encode([0xff, 0xfe, 0x00, 0x01]));
        assert_eq!(binary.byte_count, 4);

        // 合法 UTF-8 但含控制字符（终端转义等）：进 base64，免得前端把它当文本渲染。
        let control = cursor_artifact(artifact(b"\x1b[31mred\x1b[0m".to_vec()));
        assert_eq!(control.encoding, "base64");
    }

    #[test]
    fn official_call_exposes_recorded_trace_usage() {
        let summary = official_call(CursorRunTraceSummary {
            request_id: "req-1".into(),
            conversation_id: Some("conv-1".into()),
            route: "cursor_official".into(),
            model_id: Some("grok-4.7".into()),
            status: "completed".into(),
            request_bytes: 120,
            response_bytes: 2400,
            response_event_count: 10,
            http_status: Some(200),
            received_at_ms: 1_000,
            first_response_at_ms: Some(1_250),
            finished_at_ms: Some(2_250),
            input_tokens: Some(10_000),
            output_tokens: Some(400),
            total_tokens: Some(10_400),
            cache_read_tokens: Some(8_000),
            cache_write_tokens: Some(0),
            reasoning_tokens: Some(50),
            error_message: None,
        });
        assert_eq!(summary.call.route, "cursor_official");
        assert_eq!(summary.call.ttfb_ms, Some(250));
        assert_eq!(summary.call.duration_ms, Some(1_250));
        assert_eq!(summary.call.input_tokens, Some(2_000));
        assert_eq!(summary.input_token_semantics, Some(2));
        assert_eq!(summary.call.output_tokens, Some(400));
        assert_eq!(summary.call.total_tokens, Some(10_400));
        assert_eq!(summary.call.cache_read_tokens, Some(8_000));
        assert_eq!(summary.call.cache_write_tokens, Some(0));
        assert_eq!(summary.call.reasoning_tokens, Some(50));
    }

    #[test]
    fn official_default_model_id_is_mapped_to_auto() {
        let summary = official_call(CursorRunTraceSummary {
            request_id: "req-auto".into(),
            conversation_id: None,
            route: "cursor_official".into(),
            model_id: Some("default".into()),
            status: "completed".into(),
            request_bytes: 64,
            response_bytes: 128,
            response_event_count: 2,
            http_status: Some(200),
            received_at_ms: 1_000,
            first_response_at_ms: None,
            finished_at_ms: Some(1_500),
            input_tokens: None,
            output_tokens: None,
            total_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            error_message: None,
        });
        assert_eq!(summary.call.model_id, "auto");
        assert_eq!(summary.call.display_name, "auto");
    }
}
