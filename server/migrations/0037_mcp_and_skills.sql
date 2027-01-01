-- MCP 服务器、Skills、Skill 仓库及本机未纳入管理发现项忽略表。
-- enabled_apps 采用 JSON 数组存储与外部工具注册表一致的工具 ID，便于未来零迁移扩展工具矩阵。

CREATE TABLE IF NOT EXISTS mcp_servers (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    server_config TEXT NOT NULL,
    description TEXT,
    homepage TEXT,
    docs TEXT,
    tags TEXT NOT NULL DEFAULT '[]',
    enabled_apps TEXT NOT NULL DEFAULT '[]',
    created_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS skills (
    id TEXT PRIMARY KEY,
    name TEXT NOT NULL,
    description TEXT,
    directory TEXT NOT NULL UNIQUE,
    repo_host TEXT,
    repo_owner TEXT,
    repo_name TEXT,
    repo_branch TEXT,
    repo_path TEXT,
    readme_url TEXT,
    content_hash TEXT,
    enabled_apps TEXT NOT NULL DEFAULT '[]',
    installed_at_ms INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS skill_repos (
    host TEXT NOT NULL DEFAULT 'github.com',
    owner TEXT NOT NULL,
    name TEXT NOT NULL,
    branch TEXT NOT NULL DEFAULT 'main',
    enabled INTEGER NOT NULL DEFAULT 1,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (host, owner, name)
);

CREATE TABLE IF NOT EXISTS extension_ignored_discoveries (
    kind TEXT NOT NULL,
    item_key TEXT NOT NULL,
    ignored_at_ms INTEGER NOT NULL,
    PRIMARY KEY (kind, item_key)
);

-- 预置常见公开 Skill 仓库（用户可随时删除或禁用，不会主动联网下载）。
INSERT OR IGNORE INTO skill_repos(host, owner, name, branch, enabled, created_at_ms)
VALUES
    ('github.com', 'anthropics', 'skills', 'main', 1, 0),
    ('github.com', 'obra', 'superpowers', 'main', 1, 0);
