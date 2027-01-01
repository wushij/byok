-- 补齐常见高星公开 Skill 仓库（默认关闭，用户可按需一键启用，避免未启用时拖慢首次目录加载）。
INSERT OR IGNORE INTO skill_repos(host, owner, name, branch, enabled, created_at_ms)
VALUES
    ('github.com', 'ComposioHQ', 'awesome-claude-skills', 'master', 0, 0),
    ('github.com', 'cexll', 'myclaude', 'master', 0, 0),
    ('github.com', 'JimLiu', 'baoyu-skills', 'main', 0, 0);
