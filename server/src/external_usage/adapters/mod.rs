//! 外部 Agent 会话日志适配器注册表与白名单目录探测。

pub mod antigravity;
pub mod claude_code;
pub mod codebuddy;
pub mod codex;
pub mod deepseek_harness;
pub mod gemini_cli;
pub mod opencode;
pub mod qoder;
pub mod workbuddy;
pub mod zcode;

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use crate::{store::Store, Result};

#[derive(Clone, Copy, Debug, Default)]
pub struct SourceSyncStats {
    pub scanned_files: usize,
    pub inserted: usize,
    pub dedup_skipped: usize,
    pub shadowed: usize,
}

impl SourceSyncStats {
    pub fn add(&mut self, stats: crate::store::WriteUsageStats) {
        self.scanned_files += 1;
        self.inserted += stats.inserted;
        self.dedup_skipped += stats.dedup_skipped;
        self.shadowed += stats.shadowed;
    }
}

pub async fn sync_source(
    store: &Store,
    source: &str,
    home: &Path,
    local_app: Option<&Path>,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    match source {
        "claude_code" => claude_code::sync(store, source, home, hash_map, pricing_keys).await,
        "codex" => codex::sync(store, home, hash_map, pricing_keys).await,
        "opencode" => opencode::sync(store, home, hash_map, pricing_keys).await,
        "zcode" => zcode::sync(store, home, hash_map, pricing_keys).await,
        "workbuddy" => workbuddy::sync(store, home, hash_map, pricing_keys).await,
        "gemini_cli" => gemini_cli::sync(store, home, hash_map, pricing_keys).await,
        "deepseek_harness" => deepseek_harness::sync(store, home, hash_map, pricing_keys).await,
        "antigravity" => antigravity::sync(store, home, hash_map, pricing_keys).await,
        "codebuddy_cli" => codebuddy::sync(store, home, local_app, hash_map, pricing_keys).await,
        "qoder_cli" => qoder::sync(store, home, hash_map, pricing_keys).await,
        _ => Ok(SourceSyncStats::default()),
    }
}

/// 探测各工具本机是否存在会话日志目录（仅计白名单目标文件，不读内容）。
pub fn probe_source(source: &str, home: &Path, local_app: Option<&Path>) -> (bool, usize, String) {
    match source {
        "claude_code" | "claude_desktop" => {
            let dir = home.join(".claude").join("projects");
            let n = count_ext(&dir, "jsonl", 5);
            (dir.exists(), n, "~/.claude/projects".into())
        }
        "codex" => {
            let a = home.join(".codex").join("sessions");
            let b = home.join(".codex").join("archived_sessions");
            let n = count_ext(&a, "jsonl", 6)
                + count_ext(&a, "zst", 6)
                + count_ext(&b, "jsonl", 6)
                + count_ext(&b, "zst", 6);
            (a.exists() || b.exists(), n, "~/.codex/sessions".into())
        }
        "opencode" => {
            let db = home
                .join(".local")
                .join("share")
                .join("opencode")
                .join("opencode.db");
            let ok = db.is_file();
            (
                ok,
                usize::from(ok),
                "~/.local/share/opencode/opencode.db".into(),
            )
        }
        "deepseek_harness" => {
            let dir = home.join(".dsh").join("sessions");
            let n = count_ext(&dir, "zstd", 4);
            (dir.exists(), n, "~/.dsh/sessions".into())
        }
        "antigravity" => {
            let a = home
                .join(".gemini")
                .join("antigravity")
                .join("conversations");
            let b = home
                .join(".gemini")
                .join("antigravity-ide")
                .join("conversations");
            let n = count_ext(&a, "db", 1) + count_ext(&b, "db", 1);
            (
                a.exists() || b.exists(),
                n,
                "~/.gemini/antigravity/conversations".into(),
            )
        }
        "workbuddy" => {
            let dir = home.join(".workbuddy").join("projects");
            let n = count_ext(&dir, "jsonl", 5);
            (dir.exists(), n, "~/.workbuddy/projects".into())
        }
        "zcode" => {
            let db = home.join(".zcode").join("cli").join("db").join("db.sqlite");
            let ok = db.is_file();
            (ok, usize::from(ok), "~/.zcode/cli/db/db.sqlite".into())
        }
        "qoder_cli" => {
            let global = home.join(".qoder").join("projects");
            let cn = home.join(".qoder-cn").join("projects");
            let n = count_ext(&global, "jsonl", 5) + count_ext(&cn, "jsonl", 5);
            (n > 0, n, "~/.qoder/projects".into())
        }
        "gemini_cli" => {
            let dir = home.join(".gemini").join("tmp");
            let n = collect_gemini_chats(&dir).len();
            (dir.exists(), n, "~/.gemini/tmp/*/chats".into())
        }
        "grok_build" => {
            let cli_a = count_named(&home.join(".grok").join("sessions"), "updates.jsonl", 4);
            let cli_b = count_named(
                &home.join(".grok").join("archived_sessions"),
                "updates.jsonl",
                4,
            );
            let host_a = count_named(
                &home.join(".grok").join("agent-host").join("sessions"),
                "usage.json",
                2,
            );
            let host_b = count_named(
                &home
                    .join(".grok")
                    .join("agent-host-daemon")
                    .join("sessions"),
                "usage.json",
                2,
            );
            let n = cli_a + cli_b + host_a + host_b;
            (n > 0, n, "~/.grok/agent-host-daemon".into())
        }
        "pi" => {
            let dir = home.join(".pi").join("agent").join("sessions");
            (
                dir.exists(),
                count_ext(&dir, "jsonl", 4),
                "~/.pi/agent/sessions".into(),
            )
        }
        "minimax_code" => {
            let db = home
                .join(".minimax")
                .join("v2")
                .join("sqlite")
                .join("runtime-state.sqlite");
            (
                db.is_file(),
                usize::from(db.is_file()),
                "~/.minimax/v2/sqlite".into(),
            )
        }
        "kimi_code" => {
            let dir = home.join(".kimi");
            (dir.exists(), 0, "~/.kimi".into())
        }
        "oh_my_pi" => {
            let dir = home.join(".omp").join("agent").join("sessions");
            (
                dir.exists(),
                count_ext(&dir, "jsonl", 4),
                "~/.omp/agent/sessions".into(),
            )
        }
        "github_copilot_cli" => {
            let dir = home.join(".copilot");
            (dir.exists(), 0, "~/.copilot".into())
        }
        "codebuddy_cli" => {
            let ide_root = codebuddy::ide_data_root(home, local_app);
            let ide_n = codebuddy::collect_ide_conversations(&ide_root).len();
            let cli_root = home.join(".codebuddy").join("projects");
            let cli_n = count_ext(&cli_root, "jsonl", 5);
            let total = ide_n + cli_n;
            (
                total > 0 || ide_root.exists() || cli_root.exists(),
                total,
                "%LOCALAPPDATA%/CodeBuddyExtension/Data".into(),
            )
        }
        "step_code" => {
            let dir = home.join(".stepcode");
            (dir.exists(), 0, "~/.stepcode".into())
        }
        "openclaw" => {
            let dir = home.join(".openclaw");
            (dir.exists(), 0, "~/.openclaw".into())
        }
        "hermes" => {
            let dir = home.join(".hermes");
            (dir.exists(), 0, "~/.hermes".into())
        }
        _ => (false, 0, String::new()),
    }
}

pub(crate) fn collect_ext(root: &Path, ext: &str, max_depth: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk_ext(root, ext, 0, max_depth, &mut out);
    out.sort();
    out
}

fn count_ext(root: &Path, ext: &str, max_depth: usize) -> usize {
    collect_ext(root, ext, max_depth).len()
}

fn count_named(root: &Path, file_name: &str, max_depth: usize) -> usize {
    let mut count = 0;
    walk_named(root, file_name, 0, max_depth, &mut count);
    count
}

fn walk_named(dir: &Path, file_name: &str, depth: usize, max_depth: usize, count: &mut usize) {
    if depth > max_depth || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_named(&path, file_name, depth + 1, max_depth, count);
        } else if path
            .file_name()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value == file_name)
        {
            *count += 1;
        }
    }
}

fn walk_ext(dir: &Path, ext: &str, depth: usize, max_depth: usize, out: &mut Vec<PathBuf>) {
    if depth > max_depth || !dir.is_dir() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_ext(&path, ext, depth + 1, max_depth, out);
        } else if path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|value| value.eq_ignore_ascii_case(ext))
        {
            out.push(path);
        }
    }
}

pub(crate) fn collect_gemini_chats(tmp_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(projects) = std::fs::read_dir(tmp_root) else {
        return out;
    };
    for entry in projects.flatten() {
        let chats = entry.path().join("chats");
        if chats.is_dir() {
            walk_ext(&chats, "jsonl", 0, 1, &mut out);
            walk_ext(&chats, "json", 0, 1, &mut out);
        }
    }
    out.sort();
    out
}
