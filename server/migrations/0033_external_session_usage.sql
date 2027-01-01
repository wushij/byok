-- 外部 Agent 会话日志统计、增量游标、语义去重与小时级预聚合。
-- 与 llm_calls 物理隔离，不影响运行时上下文锚点、压缩关联、Harness 诊断与正文清理。

CREATE TABLE external_usage_logs (
    entry_id              TEXT PRIMARY KEY,
    source                TEXT NOT NULL,
    provider_label        TEXT NOT NULL DEFAULT 'session_log',
    session_id            TEXT,
    model_id              TEXT NOT NULL,
    raw_model_id          TEXT NOT NULL,
    pricing_model         TEXT,
    reasoning_effort      TEXT,
    status                TEXT NOT NULL DEFAULT 'completed'
        CHECK (status IN ('completed', 'failed', 'cancelled')),
    created_at_ms         INTEGER NOT NULL,
    ttfb_ms               INTEGER,
    duration_ms           INTEGER,
    -- 0=Anthropic 净输入, 1=OpenAI 含缓存, 2=已归一化净输入
    input_token_semantics INTEGER NOT NULL CHECK (input_token_semantics IN (0, 1, 2)),
    fresh_input_tokens    INTEGER NOT NULL DEFAULT 0 CHECK (fresh_input_tokens >= 0),
    cache_read_tokens     INTEGER NOT NULL DEFAULT 0 CHECK (cache_read_tokens >= 0),
    cache_write_tokens    INTEGER NOT NULL DEFAULT 0 CHECK (cache_write_tokens >= 0),
    output_tokens         INTEGER NOT NULL DEFAULT 0 CHECK (output_tokens >= 0),
    reasoning_tokens      INTEGER NOT NULL DEFAULT 0 CHECK (reasoning_tokens >= 0),
    total_tokens          INTEGER NOT NULL DEFAULT 0 CHECK (total_tokens >= 0),
    -- 若命中 BYOK llm_calls 同一笔请求，记下对应 call_id；汇总与列表默认排除此行以防双算。
    shadowed_by_call_id   TEXT,
    source_file           TEXT NOT NULL
);

CREATE INDEX idx_ext_usage_created
    ON external_usage_logs(created_at_ms DESC) WHERE shadowed_by_call_id IS NULL;
CREATE INDEX idx_ext_usage_source_created
    ON external_usage_logs(source, created_at_ms DESC) WHERE shadowed_by_call_id IS NULL;
CREATE INDEX idx_ext_usage_model_created
    ON external_usage_logs(model_id, created_at_ms DESC) WHERE shadowed_by_call_id IS NULL;
CREATE INDEX idx_ext_usage_source_file
    ON external_usage_logs(source_file);

CREATE TABLE session_log_sync (
    file_path             TEXT PRIMARY KEY,
    source                TEXT NOT NULL,
    last_modified_ms      INTEGER NOT NULL,
    last_file_size        INTEGER NOT NULL,
    last_line_offset      INTEGER NOT NULL DEFAULT 0,
    last_byte_offset      INTEGER,
    last_tail_fingerprint INTEGER,
    parser_state_json     TEXT,
    last_synced_at_ms     INTEGER NOT NULL
);

CREATE INDEX idx_session_log_sync_source ON session_log_sync(source);

CREATE TABLE session_usage_dedup (
    source       TEXT NOT NULL,
    entry_id     TEXT NOT NULL,
    semantic_id  TEXT NOT NULL,
    has_entry_id INTEGER NOT NULL DEFAULT 0 CHECK (has_entry_id IN (0, 1)),
    PRIMARY KEY (source, entry_id)
);

CREATE INDEX idx_ext_dedup_semantic
    ON session_usage_dedup(source, semantic_id, has_entry_id);

-- 按 UTC 小时整点预聚合，兼顾数万条历史查询速度、任意本地时区日历及东八区峰谷计价。
CREATE TABLE external_usage_hourly_rollups (
    bucket_start_ms    INTEGER NOT NULL,
    source             TEXT NOT NULL,
    model_id           TEXT NOT NULL,
    calls              INTEGER NOT NULL DEFAULT 0,
    failed_calls       INTEGER NOT NULL DEFAULT 0,
    fresh_input_tokens INTEGER NOT NULL DEFAULT 0,
    cache_read_tokens  INTEGER NOT NULL DEFAULT 0,
    cache_write_tokens INTEGER NOT NULL DEFAULT 0,
    output_tokens      INTEGER NOT NULL DEFAULT 0,
    PRIMARY KEY (bucket_start_ms, source, model_id)
);

CREATE INDEX idx_ext_rollup_source_bucket
    ON external_usage_hourly_rollups(source, bucket_start_ms);
