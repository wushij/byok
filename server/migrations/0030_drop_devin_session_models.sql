-- Devin 客户端支持已移除，这张表只服务旧的会话到模型映射，没有其他读取方。
-- 保留 0026 的迁移记录以维持已发布数据库的校验链，这里只清理它创建的表。
DROP TABLE IF EXISTS devin_session_models;
