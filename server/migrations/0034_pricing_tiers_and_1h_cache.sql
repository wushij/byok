-- 外部 Agent 特殊计价档位（Codex Fast/Ultrafast/>272K 长上下文）与 Anthropic 1 小时缓存写入支持。

ALTER TABLE external_usage_logs
    ADD COLUMN service_tier TEXT;

ALTER TABLE external_usage_logs
    ADD COLUMN pricing_tier TEXT;

ALTER TABLE external_usage_logs
    ADD COLUMN cache_write_1h_tokens INTEGER NOT NULL DEFAULT 0
    CHECK (cache_write_1h_tokens >= 0);

-- 重建纯派生小时桶预聚合表：将 pricing_tier 纳入主键，并累加 cache_write_1h_tokens，
-- 确保概览页价值估算与调用页单笔估算使用完全一致的倍率与 1h 缓存写入口径。
CREATE TABLE external_usage_hourly_rollups_new (
    bucket_start_ms       INTEGER NOT NULL,
    source                TEXT NOT NULL,
    model_id              TEXT NOT NULL,
    pricing_tier          TEXT NOT NULL DEFAULT '',
    calls                 INTEGER NOT NULL DEFAULT 0,
    failed_calls          INTEGER NOT NULL DEFAULT 0,
    fresh_input_tokens    INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens    INTEGER NOT NULL DEFAULT 0,
    cache_write_1h_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens         INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (bucket_start_ms, source, model_id, pricing_tier)
);

INSERT INTO external_usage_hourly_rollups_new(
    bucket_start_ms, source, model_id, pricing_tier, calls, failed_calls,
    fresh_input_tokens, cache_read_tokens, cache_write_tokens, cache_write_1h_tokens, output_tokens
)
SELECT
    bucket_start_ms, source, model_id, '', calls, failed_calls,
    fresh_input_tokens, cache_read_tokens, cache_write_tokens, 0, output_tokens
FROM external_usage_hourly_rollups;

DROP TABLE external_usage_hourly_rollups;

ALTER TABLE external_usage_hourly_rollups_new RENAME TO external_usage_hourly_rollups;

CREATE INDEX idx_ext_rollup_source_bucket
    ON external_usage_hourly_rollups(source, bucket_start_ms);
