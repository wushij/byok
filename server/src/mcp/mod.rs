//! MCP 服务器管理域：统一清单、跨工具无损同步、本机未管理配置发现与勾选导入。

pub mod adapters;
pub mod connectivity;
pub mod io;
pub mod targets;
pub mod validation;

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    store::{McpServerRecord, Store},
    Error, Result,
};

use self::{
    adapters::{read_target_servers, sync_server_to_target},
    targets::{list_tool_statuses, user_home_dir, ToolTargetStatus, TOOL_TARGETS},
    validation::{
        normalize_server_spec, spec_summary, spec_transport_type, transport_signature,
        validate_server_id, validate_server_spec,
    },
};

const IGNORED_KIND_MCP: &str = "mcp";

#[derive(Clone, Debug, Serialize)]
pub struct McpServerView {
    pub id: String,
    pub name: String,
    pub server_config: Value,
    pub transport_type: String,
    pub summary: String,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub docs: Option<String>,
    pub tags: Vec<String>,
    pub enabled_apps: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredMcpItem {
    pub id: String,
    pub spec: Value,
    pub transport_type: String,
    pub summary: String,
    pub sources: Vec<String>,
    pub already_managed: bool,
    pub conflict: bool,
    pub ignored: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct McpOverview {
    pub servers: Vec<McpServerView>,
    pub tools: Vec<ToolTargetStatus>,
    pub unmanaged_count: usize,
    pub ignored_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct UpsertMcpInput {
    pub id: String,
    pub name: Option<String>,
    pub server_config: Value,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub docs: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub enabled_apps: Vec<String>,
    /// 同步失败的工具报错不阻塞保存还是严格失败（默认严格返回错误列表）。
    #[serde(default)]
    pub sync_enabled_apps: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ToggleMcpResult {
    pub server: McpServerView,
}

#[derive(Clone, Debug, Serialize)]
pub struct BulkToggleMcpResult {
    pub updated: usize,
    pub failed: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportMcpResult {
    pub imported: usize,
    pub merged: usize,
    pub skipped: Vec<String>,
}

#[derive(Clone)]
pub struct McpService {
    store: Store,
}

impl McpService {
    pub fn new(store: Store) -> Self {
        Self { store }
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub async fn overview(&self) -> Result<McpOverview> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let records = self.store.list_mcp_servers().await?;
        let discovered = self.discover_with_home(&home, &records).await?;
        let unmanaged_count = discovered
            .iter()
            .filter(|d| !d.already_managed && !d.ignored)
            .count();
        let ignored_count = discovered.iter().filter(|d| d.ignored).count();
        Ok(McpOverview {
            servers: records.into_iter().map(to_view).collect(),
            tools: list_tool_statuses(&home, true),
            unmanaged_count,
            ignored_count,
        })
    }

    pub async fn upsert(&self, input: UpsertMcpInput) -> Result<McpServerView> {
        let id = validate_server_id(&input.id)?;
        validate_server_spec(&input.server_config)?;
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let spec = normalize_server_spec(&input.server_config);
        let existing = self.store.get_mcp_server(&id).await?;
        let name = input
            .name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.clone());
        let valid_apps: Vec<String> = input
            .enabled_apps
            .into_iter()
            .filter(|a| targets::find_target(a).is_some_and(|t| t.supports_mcp))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();

        let previous_apps: BTreeSet<String> = existing
            .as_ref()
            .map(|r| r.enabled_apps.iter().cloned().collect())
            .unwrap_or_default();
        let next_apps: BTreeSet<String> = valid_apps.iter().cloned().collect();

        // 对编辑后仍然启用或新启用的工具同步新配置；对取消勾选的工具执行移除。
        // 同步前快照涉及的本地配置文件，任一工具失败时立即回滚，避免配置与数据库分裂。
        let should_sync = input.sync_enabled_apps || existing.is_some();
        if should_sync {
            let involved: Vec<String> = next_apps.union(&previous_apps).cloned().collect();
            let snapshots = snapshot_target_files(&involved, &home);
            let mut errors = Vec::new();
            for app in &next_apps {
                if let Err(err) = sync_server_to_target(app, &home, &id, Some(&spec)) {
                    errors.push(format!("{app}: {err}"));
                }
            }
            for app in previous_apps.difference(&next_apps) {
                if let Err(err) = sync_server_to_target(app, &home, &id, None) {
                    errors.push(format!("{app}: {err}"));
                }
            }
            if !errors.is_empty() {
                restore_target_files(&snapshots);
                return Err(Error::Config(format!(
                    "同步 MCP 到部分工具失败（已回滚变更）：{}",
                    errors.join("；")
                )));
            }
        }

        let record = McpServerRecord {
            id,
            name,
            server_config: spec,
            description: clean_opt(input.description),
            homepage: clean_opt(input.homepage),
            docs: clean_opt(input.docs),
            tags: input
                .tags
                .into_iter()
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
                .collect(),
            enabled_apps: valid_apps,
            created_at_ms: existing.as_ref().map(|r| r.created_at_ms).unwrap_or(0),
            updated_at_ms: 0,
        };
        let saved = self.store.upsert_mcp_server(&record).await?;
        Ok(to_view(saved))
    }

    pub async fn remove(&self, id: &str, remove_from_apps: bool) -> Result<()> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        if let Some(existing) = self.store.get_mcp_server(id).await? {
            if remove_from_apps {
                let snapshots = snapshot_target_files(&existing.enabled_apps, &home);
                let mut errors = Vec::new();
                for app in &existing.enabled_apps {
                    if let Err(err) = sync_server_to_target(app, &home, id, None) {
                        errors.push(format!("{app}: {err}"));
                    }
                }
                if !errors.is_empty() {
                    restore_target_files(&snapshots);
                    return Err(Error::Config(format!(
                        "从部分工具移除失败（已回滚变更）：{}",
                        errors.join("；")
                    )));
                }
            }
        }
        self.store.delete_mcp_server(id).await?;
        Ok(())
    }

    pub async fn set_app_enabled(
        &self,
        id: &str,
        app_id: &str,
        enabled: bool,
    ) -> Result<ToggleMcpResult> {
        let target = targets::find_target(app_id)
            .ok_or_else(|| Error::Config(format!("未知工具：{app_id}")))?;
        if !target.supports_mcp {
            return Err(Error::Config(format!("{} 暂不支持 MCP 配置", target.label)));
        }
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let record = self
            .store
            .get_mcp_server(id)
            .await?
            .ok_or_else(|| Error::Config(format!("未找到 MCP 服务器：{id}")))?;

        // 先写目标工具本地配置文件，成功后再更新数据库，避免状态漂移。
        let payload = if enabled {
            Some(&record.server_config)
        } else {
            None
        };
        sync_server_to_target(app_id, &home, id, payload)?;

        let mut next: BTreeSet<String> = record.enabled_apps.into_iter().collect();
        if enabled {
            next.insert(app_id.to_owned());
        } else {
            next.remove(app_id);
        }
        let apps: Vec<String> = next.into_iter().collect();
        let saved = self.store.set_mcp_server_apps(id, &apps).await?;
        Ok(ToggleMcpResult {
            server: to_view(saved),
        })
    }

    pub async fn bulk_set_app(
        &self,
        app_id: &str,
        server_ids: &[String],
        enabled: bool,
    ) -> Result<BulkToggleMcpResult> {
        let mut updated = 0usize;
        let mut failed = Vec::new();
        for id in server_ids {
            match self.set_app_enabled(id, app_id, enabled).await {
                Ok(_) => updated += 1,
                Err(err) => failed.push(format!("{id}: {err}")),
            }
        }
        Ok(BulkToggleMcpResult { updated, failed })
    }

    pub async fn discover(&self, include_ignored: bool) -> Result<Vec<DiscoveredMcpItem>> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let records = self.store.list_mcp_servers().await?;
        let items = self.discover_with_home(&home, &records).await?;
        Ok(if include_ignored {
            items
        } else {
            items.into_iter().filter(|i| !i.ignored).collect()
        })
    }

    async fn discover_with_home(
        &self,
        home: &std::path::Path,
        records: &[McpServerRecord],
    ) -> Result<Vec<DiscoveredMcpItem>> {
        let ignored: BTreeSet<String> = self
            .store
            .list_ignored_discoveries(IGNORED_KIND_MCP)
            .await?
            .into_iter()
            .collect();
        let existing_map: BTreeMap<&str, &McpServerRecord> =
            records.iter().map(|r| (r.id.as_str(), r)).collect();

        let mut found: BTreeMap<String, (Value, Vec<String>, bool)> = BTreeMap::new();
        for target in TOOL_TARGETS.iter().filter(|t| t.supports_mcp) {
            let Ok(entries) = read_target_servers(target.id, home) else {
                continue;
            };
            for entry in entries {
                if !entry.enabled || is_internal_runtime_mcp(target.id, &entry.id) {
                    continue;
                }
                let sig = canonical_transport_signature(&entry.spec);
                let row = found
                    .entry(entry.id.clone())
                    .or_insert_with(|| (entry.spec.clone(), Vec::new(), false));
                // 优先采用非 `cmd /c` 包装的直接启动命令作为主定义（如直接 `node.exe`）。
                if is_cmd_wrapped(&row.0) && !is_cmd_wrapped(&entry.spec) {
                    row.0 = entry.spec.clone();
                }
                if canonical_transport_signature(&row.0) != sig {
                    row.2 = true;
                }
                if !row.1.iter().any(|s| s == target.id) {
                    row.1.push(target.id.to_owned());
                }
            }
        }

        let mut items = Vec::new();
        for (id, (spec, sources, mut conflict)) in found {
            let already_managed = if let Some(existing) = existing_map.get(id.as_str()) {
                if canonical_transport_signature(&existing.server_config)
                    != canonical_transport_signature(&spec)
                {
                    conflict = true;
                }
                true
            } else {
                false
            };
            items.push(DiscoveredMcpItem {
                ignored: ignored.contains(&id),
                transport_type: spec_transport_type(&spec).into(),
                summary: spec_summary(&spec),
                id,
                spec,
                sources,
                already_managed,
                conflict,
            });
        }
        Ok(items)
    }

    pub async fn import_discovered(&self, selected_ids: &[String]) -> Result<ImportMcpResult> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let wanted: BTreeSet<&str> = selected_ids.iter().map(String::as_str).collect();
        let records = self.store.list_mcp_servers().await?;
        let mut existing: BTreeMap<String, McpServerRecord> =
            records.into_iter().map(|r| (r.id.clone(), r)).collect();

        let mut imported = 0usize;
        let mut merged = 0usize;
        let mut skipped = Vec::new();
        let mut collected: Vec<(String, String, Value, bool)> = Vec::new();
        let mut preferred_spec: BTreeMap<String, Value> = BTreeMap::new();

        // 先收集所有待导入项，并为每个服务挑选最干净的非 `cmd /c` 基准定义，
        // 避免按扫描顺序先把 Claude Code 的 `cmd /c` 包装写入数据库而把其他工具全部判为不一致跳过。
        for target in TOOL_TARGETS.iter().filter(|t| t.supports_mcp) {
            let entries = match read_target_servers(target.id, &home) {
                Ok(list) => list,
                Err(err) => {
                    skipped.push(format!("{}: {err}", target.label));
                    continue;
                }
            };
            for entry in entries {
                if !entry.enabled
                    || !wanted.contains(entry.id.as_str())
                    || is_internal_runtime_mcp(target.id, &entry.id)
                {
                    continue;
                }
                let spec = normalize_server_spec(&entry.spec);
                if let Err(err) = validate_server_spec(&spec) {
                    skipped.push(format!("{} ({}): {err}", entry.id, target.label));
                    continue;
                }
                preferred_spec
                    .entry(entry.id.clone())
                    .and_modify(|cur| {
                        if is_cmd_wrapped(cur) && !is_cmd_wrapped(&spec) {
                            *cur = spec.clone();
                        }
                    })
                    .or_insert_with(|| spec.clone());
                collected.push((entry.id, target.id.to_owned(), spec, entry.enabled));
            }
        }

        for (id, app_id, spec, enabled) in collected {
            let target_label = targets::find_target(&app_id)
                .map(|t| t.label)
                .unwrap_or(app_id.as_str());
            if let Some(current) = existing.get_mut(&id) {
                if canonical_transport_signature(&current.server_config)
                    != canonical_transport_signature(&spec)
                {
                    skipped.push(format!("{id} ({target_label}): 与已管理配置不一致，已跳过"));
                    continue;
                }
                let mut apps: BTreeSet<String> = current.enabled_apps.iter().cloned().collect();
                if enabled {
                    apps.insert(app_id);
                }
                current.enabled_apps = apps.into_iter().collect();
                self.store.upsert_mcp_server(current).await?;
                merged += 1;
            } else {
                let chosen = preferred_spec.get(&id).cloned().unwrap_or(spec);
                let apps = if enabled { vec![app_id] } else { Vec::new() };
                let rec = McpServerRecord {
                    id: id.clone(),
                    name: id.clone(),
                    server_config: chosen,
                    description: None,
                    homepage: None,
                    docs: None,
                    tags: Vec::new(),
                    enabled_apps: apps,
                    created_at_ms: 0,
                    updated_at_ms: 0,
                };
                let saved = self.store.upsert_mcp_server(&rec).await?;
                existing.insert(saved.id.clone(), saved);
                imported += 1;
            }
        }
        Ok(ImportMcpResult {
            imported,
            merged,
            skipped,
        })
    }

    pub async fn ignore_discovered(&self, ids: &[String]) -> Result<()> {
        self.store.ignore_discoveries(IGNORED_KIND_MCP, ids).await
    }

    pub async fn clear_ignored(&self) -> Result<()> {
        self.store.clear_ignored_discoveries(IGNORED_KIND_MCP).await
    }

    /// 解析待检测 MCP 服务列表（不传 `server_ids` 时默认仅检测已至少启用 1 个工具的服务）。
    pub async fn resolve_probe_targets(
        &self,
        server_ids: Option<&[String]>,
        include_disabled: bool,
    ) -> Result<Vec<connectivity::ProbeTarget>> {
        let records = self.store.list_mcp_servers().await?;
        let filter_ids: Option<BTreeSet<&str>> =
            server_ids.map(|ids| ids.iter().map(|s| s.as_str()).collect::<BTreeSet<_>>());
        let targets = records
            .into_iter()
            .filter(|rec| {
                if let Some(ids) = filter_ids.as_ref() {
                    if !ids.contains(rec.id.as_str()) {
                        return false;
                    }
                    // 显式指定 ID 时仍允许 include_disabled=true 的单条检测。
                    include_disabled || !rec.enabled_apps.is_empty()
                } else {
                    include_disabled || !rec.enabled_apps.is_empty()
                }
            })
            .map(|rec| connectivity::ProbeTarget {
                server_id: rec.id,
                server_config: rec.server_config,
            })
            .collect();
        Ok(targets)
    }
}

fn to_view(r: McpServerRecord) -> McpServerView {
    let transport_type = spec_transport_type(&r.server_config).to_owned();
    let summary = spec_summary(&r.server_config);
    McpServerView {
        id: r.id,
        name: r.name,
        server_config: r.server_config,
        transport_type,
        summary,
        description: r.description,
        homepage: r.homepage,
        docs: r.docs,
        tags: r.tags,
        enabled_apps: r.enabled_apps,
        created_at_ms: r.created_at_ms,
        updated_at_ms: r.updated_at_ms,
    }
}

/// 过滤由宿主桌面应用动态注入、绑定版本号路径且不可跨工具共用的内部运行时条目。
fn is_internal_runtime_mcp(target_id: &str, server_id: &str) -> bool {
    target_id == "codex" && matches!(server_id, "node_repl" | "cua_repl")
}

/// 判断 MCP 启动定义是否被 Windows `cmd /c` 外壳包裹。
fn is_cmd_wrapped(spec: &Value) -> bool {
    let Some(cmd) = spec.get("command").and_then(Value::as_str) else {
        return false;
    };
    let exe = cmd
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(cmd)
        .to_ascii_lowercase();
    if exe != "cmd" && exe != "cmd.exe" {
        return false;
    }
    spec.get("args")
        .and_then(Value::as_array)
        .is_some_and(|args| {
            args.iter()
                .filter_map(Value::as_str)
                .any(|arg| arg.eq_ignore_ascii_case("/c"))
        })
}

/// 提取归一化传输签名（仅用于等价性判定，不修改存储内容）：
/// 剥离 Windows `cmd [/d] /c` 外壳、统一路径斜杠并将 `node.exe` 绝对路径归并到 `node`。
fn canonical_transport_signature(spec: &Value) -> Value {
    let mut sig = transport_signature(spec);
    let Some(obj) = sig.as_object_mut() else {
        return sig;
    };
    let Some(raw_cmd) = obj
        .get("command")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return sig;
    };
    let mut cmd = raw_cmd;
    let mut args: Vec<String> = obj
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();

    if is_cmd_wrapped(spec) {
        if let Some(idx) = args.iter().position(|a| a.eq_ignore_ascii_case("/c")) {
            let rest = args.split_off(idx + 1);
            if let Some((first, tail)) = rest.split_first() {
                cmd = first.clone();
                args = tail.to_vec();
            }
        }
    }
    let normalized_cmd = {
        let base = cmd
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(&cmd)
            .to_ascii_lowercase();
        if base == "node.exe" || base == "node" {
            "node".to_owned()
        } else {
            cmd.replace('\\', "/").to_ascii_lowercase()
        }
    };
    let normalized_args: Vec<Value> = args
        .into_iter()
        .map(|arg| {
            let unified = arg.replace('\\', "/");
            if unified.contains(":/") {
                Value::String(unified.to_ascii_lowercase())
            } else {
                Value::String(unified)
            }
        })
        .collect();
    obj.insert("command".into(), Value::String(normalized_cmd));
    obj.insert("args".into(), Value::Array(normalized_args));
    sig
}

fn clean_opt(value: Option<String>) -> Option<String> {
    value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty())
}

/// 在多工具批量同步前快照涉及的本地配置文件（去重后记录原始字节或不存在状态）。
fn snapshot_target_files(
    apps: &[String],
    home: &std::path::Path,
) -> Vec<(std::path::PathBuf, Option<Vec<u8>>)> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for app in apps {
        for path in adapters::target_config_paths(app, home) {
            if !seen.insert(path.clone()) {
                continue;
            }
            let bytes = std::fs::read(&path).ok();
            out.push((path, bytes));
        }
    }
    out
}

/// 将多工具同步失败前快照的文件恢复至原始状态。
fn restore_target_files(snapshots: &[(std::path::PathBuf, Option<Vec<u8>>)]) {
    for (path, original) in snapshots.iter().rev() {
        match original {
            Some(bytes) => {
                if let Err(err) = io::atomic_write_private(path, bytes) {
                    tracing::error!(path = %path.display(), %err, "回滚 MCP 配置文件失败");
                }
            }
            None => {
                if path.exists() {
                    if let Err(err) = std::fs::remove_file(path) {
                        tracing::error!(path = %path.display(), %err, "清理新建 MCP 配置文件失败");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_and_opencode_and_codex_round_trip_preserve_unrelated_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // Claude Code 保留原有非 mcp 字段
        let claude_path = home.join(".claude.json");
        std::fs::write(
            &claude_path,
            r#"{"theme":"dark","hasCompletedOnboarding":true,"mcpServers":{"keep":{"command":"node"}}}"#,
        )
        .unwrap();
        let spec =
            json!({"type":"stdio","command":"npx","args":["-y","@pkg/mcp"],"env":{"FOO":"bar"}});
        sync_server_to_target("claude_code", home, "demo", Some(&spec)).unwrap();
        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&claude_path).unwrap()).unwrap();
        assert_eq!(updated["theme"], "dark");
        assert!(updated["mcpServers"]["keep"].is_object());
        assert_eq!(updated["mcpServers"]["demo"]["command"], "npx");
        assert_eq!(read_target_servers("claude_code", home).unwrap().len(), 2);

        // OpenCode local/remote 双向转换
        let opencode_path = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(opencode_path.parent().unwrap()).unwrap();
        std::fs::write(
            &opencode_path,
            r#"{"$schema":"https://opencode.ai/config.json"}"#,
        )
        .unwrap();
        sync_server_to_target("opencode", home, "demo", Some(&spec)).unwrap();
        let oc: Value =
            serde_json::from_str(&std::fs::read_to_string(&opencode_path).unwrap()).unwrap();
        assert_eq!(oc["mcp"]["demo"]["type"], "local");
        assert_eq!(
            oc["mcp"]["demo"]["command"],
            json!(["npx", "-y", "@pkg/mcp"])
        );
        assert_eq!(oc["mcp"]["demo"]["environment"]["FOO"], "bar");
        let parsed = read_target_servers("opencode", home).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].spec["command"], "npx");

        // Codex TOML 保留注释与无关段
        let codex_path = home.join(".codex").join("config.toml");
        std::fs::create_dir_all(codex_path.parent().unwrap()).unwrap();
        std::fs::write(
            &codex_path,
            "# user comment\nmodel = \"gpt-5\"\n\n[mcp_servers.other]\ncommand = \"uvx\"\n",
        )
        .unwrap();
        sync_server_to_target("codex", home, "demo", Some(&spec)).unwrap();
        let toml_text = std::fs::read_to_string(&codex_path).unwrap();
        assert!(toml_text.contains("# user comment"));
        assert!(toml_text.contains("model = \"gpt-5\""));
        assert!(toml_text.contains("other"));
        assert!(toml_text.contains("demo"));
        sync_server_to_target("codex", home, "demo", None).unwrap();
        let after_remove = read_target_servers("codex", home).unwrap();
        assert_eq!(after_remove.len(), 1);
        assert_eq!(after_remove[0].id, "other");
    }

    #[test]
    fn antigravity_maps_tool_filters_and_strips_ignored_auth_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agy_path = home.join(".gemini").join("config").join("mcp_config.json");
        std::fs::create_dir_all(agy_path.parent().unwrap()).unwrap();
        std::fs::write(&agy_path, "").unwrap(); // 0 字节文件

        let spec = json!({
            "type": "http",
            "url": "https://example.com/mcp",
            "bearer_token_env_var": "TOKEN",
            "enabled_tools": ["search"],
            "disabled_tools": ["delete"]
        });
        sync_server_to_target("antigravity", home, "remote", Some(&spec)).unwrap();
        let doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&agy_path).unwrap()).unwrap();
        assert!(doc["mcpServers"]["remote"]
            .get("bearer_token_env_var")
            .is_none());
        assert_eq!(
            doc["mcpServers"]["remote"]["enabledTools"],
            json!(["search"])
        );
        assert_eq!(
            doc["mcpServers"]["remote"]["disabledTools"],
            json!(["delete"])
        );
    }

    #[test]
    fn pi_and_antigravity_and_omp_reject_sse_and_codebuddy_prefers_first_existing_file() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let sse = json!({"type": "sse", "url": "https://example.com/sse"});
        assert!(sync_server_to_target("pi", home, "s", Some(&sse)).is_err());
        assert!(sync_server_to_target("antigravity", home, "s", Some(&sse)).is_err());
        assert!(sync_server_to_target("oh_my_pi", home, "s", Some(&sse)).is_err());

        let cb_dir = home.join(".codebuddy");
        std::fs::create_dir_all(&cb_dir).unwrap();
        std::fs::write(cb_dir.join("mcp.json"), r#"{"mcpServers":{}}"#).unwrap();
        assert_eq!(targets::codebuddy_mcp_path(home), cb_dir.join("mcp.json"));
    }

    #[test]
    fn hermes_yaml_round_trip_preserves_other_sections() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let path = home.join(".hermes").join("config.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "model: gpt-5\nmax_turns: 20\n").unwrap();
        let spec = json!({"type":"stdio","command":"npx","args":["-y","server"]});
        sync_server_to_target("hermes", home, "s1", Some(&spec)).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("model: gpt-5"));
        assert!(text.contains("max_turns: 20"));
        assert_eq!(read_target_servers("hermes", home).unwrap().len(), 1);
        sync_server_to_target("hermes", home, "s1", None).unwrap();
        assert!(read_target_servers("hermes", home).unwrap().is_empty());
    }

    #[test]
    fn hermes_reenable_dedups_enabled_and_opencode_preserves_extra_fields() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        let hermes_path = home.join(".hermes").join("config.yaml");
        std::fs::create_dir_all(hermes_path.parent().unwrap()).unwrap();
        std::fs::write(
            &hermes_path,
            "mcp_servers:\n  s1:\n    command: uvx\n    cwd: /work\n    enabled: false\n",
        )
        .unwrap();
        let spec = json!({"type":"stdio","command":"npx","args":["-y","server"]});
        sync_server_to_target("hermes", home, "s1", Some(&spec)).unwrap();
        let hermes_out = std::fs::read_to_string(&hermes_path).unwrap();
        assert_eq!(hermes_out.matches("enabled:").count(), 1);
        assert!(hermes_out.contains("enabled: true"));
        assert!(hermes_out.contains("cwd: /work"));

        std::fs::write(&hermes_path, "mcp_servers: { s1: { command: uvx } }\n").unwrap();
        assert!(sync_server_to_target("hermes", home, "s1", Some(&spec)).is_err());

        let oc_path = home.join(".config").join("opencode").join("opencode.json");
        std::fs::create_dir_all(oc_path.parent().unwrap()).unwrap();
        std::fs::write(
            &oc_path,
            r#"{"mcp":{"s1":{"type":"local","command":["old"],"timeout":9000,"oauth":false,"enabled":false}}}"#,
        )
        .unwrap();
        sync_server_to_target("opencode", home, "s1", Some(&spec)).unwrap();
        let oc_doc: Value =
            serde_json::from_str(&std::fs::read_to_string(&oc_path).unwrap()).unwrap();
        assert_eq!(oc_doc["mcp"]["s1"]["timeout"], 9000);
        assert_eq!(oc_doc["mcp"]["s1"]["oauth"], false);
        assert_eq!(oc_doc["mcp"]["s1"]["enabled"], true);

        let dsh_path = home
            .join(".dsh")
            .join("profiles")
            .join("desktop")
            .join("cordis.patch.yml");
        std::fs::create_dir_all(dsh_path.parent().unwrap()).unwrap();
        std::fs::write(&dsh_path, "plugins:\n  foo: bar\n").unwrap();
        assert!(sync_server_to_target("deepseek_harness", home, "s1", Some(&spec)).is_err());
    }

    #[test]
    fn antigravity_respects_disabled_flag_on_read_and_clears_on_enable() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let agy_path = home.join(".gemini").join("config").join("mcp_config.json");
        std::fs::create_dir_all(agy_path.parent().unwrap()).unwrap();
        std::fs::write(
            &agy_path,
            r#"{
                "mcpServers": {
                    "chrome-devtools": { "command": "npx", "args": ["-y", "chrome-devtools-mcp@latest"], "disabled": true },
                    "image-gen": { "command": "node", "args": ["image-gen.mjs"], "disabled": false },
                    "search": { "command": "node", "args": ["search.mjs"] }
                }
            }"#,
        )
        .unwrap();

        let entries = read_target_servers("antigravity", home).unwrap();
        let map: BTreeMap<_, _> = entries.into_iter().map(|e| (e.id, e.enabled)).collect();
        assert_eq!(map.get("chrome-devtools"), Some(&false));
        assert_eq!(map.get("image-gen"), Some(&true));
        assert_eq!(map.get("search"), Some(&true));

        let spec = json!({ "type": "stdio", "command": "node", "args": ["local-cdt.js"] });
        sync_server_to_target("antigravity", home, "chrome-devtools", Some(&spec)).unwrap();
        let updated: Value =
            serde_json::from_str(&std::fs::read_to_string(&agy_path).unwrap()).unwrap();
        assert!(updated["mcpServers"]["chrome-devtools"]
            .get("disabled")
            .is_none());
        assert_eq!(updated["mcpServers"]["chrome-devtools"]["command"], "node");
    }
}
