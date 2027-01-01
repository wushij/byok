-- 调用页状态筛选复合索引：消除按「成功 / 失败」切换时对 llm_calls 与 external_usage_logs 的全表扫描。
CREATE INDEX IF NOT EXISTS llm_calls_status_created
    ON llm_calls(status, created_at_ms DESC);

CREATE INDEX IF NOT EXISTS idx_ext_usage_status_created
    ON external_usage_logs(status, created_at_ms DESC)
    WHERE shadowed_by_call_id IS NULL;

CREATE INDEX IF NOT EXISTS cursor_run_traces_route_status_received
    ON cursor_run_traces(route, status, received_at_ms DESC);
