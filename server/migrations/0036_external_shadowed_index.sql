-- 为已消影（与 BYOK 转发重合）的外部会话日志补充部分索引。
-- 本机 17 万+ 行中通常仅有数百行被消影，该索引可将 external_storage_stats 与
-- external_source_counts 的消影计数从全表扫描（48~94 ms）降至亚毫秒级。
CREATE INDEX IF NOT EXISTS idx_ext_usage_shadowed
    ON external_usage_logs(source)
    WHERE shadowed_by_call_id IS NOT NULL;
