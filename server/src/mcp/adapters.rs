//! 各 AI 编程工具原生 MCP 配置格式与统一规范之间的无损读写、发现和转换适配器。

use std::{
    collections::BTreeMap,
    fs,
    path::Path,
    sync::{Mutex, OnceLock},
};

use serde_json::{json, Map, Value};

use crate::{Error, Result};

use super::{
    io::{read_json_object, read_toml_doc, write_json_object, write_toml_doc},
    targets::{
        codebuddy_mcp_path, dsh_profile_paths, grok_desktop_mcp_path, mcp_config_path,
        opencode_mcp_path, qoder_dir,
    },
    validation::{normalize_server_spec, spec_transport_type, validate_server_spec},
};

static IO_LOCK: OnceLock<Mutex<()>> = OnceLock::new();

fn lock_io() -> std::sync::MutexGuard<'static, ()> {
    IO_LOCK
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// 从单个工具配置文件读取出的 MCP 条目。
#[derive(Clone, Debug)]
pub struct NativeMcpEntry {
    pub id: String,
    pub spec: Value,
    pub enabled: bool,
}

const STANDARD_TRANSPORT_FIELDS: &[&str] = &[
    "command",
    "args",
    "env",
    "cwd",
    "url",
    "httpUrl",
    "headers",
    "type",
    "transport",
];

const AGY_IGNORED_AUTH_FIELDS: &[&str] = &[
    "http_headers_helper",
    "headersHelper",
    "headers_helper",
    "bearer_token_env_var",
    "env_http_headers",
    "auth_provider_type",
];

/// 返回某个工具在 MCP 同步时可能读写的本地配置文件路径，用于多工具同步失败时原子回滚。
pub fn target_config_paths(target_id: &str, home: &Path) -> Vec<std::path::PathBuf> {
    match target_id {
        "claude_code" => vec![home.join(".claude.json")],
        "gemini_cli" => vec![home.join(".gemini").join("settings.json")],
        "antigravity" => vec![home.join(".gemini").join("config").join("mcp_config.json")],
        "workbuddy" => vec![home.join(".workbuddy").join("mcp.json")],
        "codebuddy_cli" => vec![codebuddy_mcp_path(home)],
        "zcode" => vec![home.join(".zcode").join("cli").join("config.json")],
        "qoder_cli" => vec![qoder_dir(home).join("settings.json")],
        "pi" => vec![home.join(".pi").join("agent").join("mcp.json")],
        "oh_my_pi" => vec![home.join(".omp").join("agent").join("mcp.json")],
        "minimax_code" => vec![home.join(".minimax").join("mcp.json")],
        "kimi_code" => vec![home.join(".kimi-code").join("mcp.json")],
        "github_copilot_cli" => vec![home.join(".copilot").join("mcp-config.json")],
        "opencode" => vec![opencode_mcp_path(home)],
        "codex" => vec![home.join(".codex").join("config.toml")],
        "step_code" => vec![home.join(".stepcode").join("config.toml")],
        "grok_build" => vec![
            home.join(".grok").join("config.toml"),
            grok_desktop_mcp_path(home),
        ],
        "hermes" => vec![home.join(".hermes").join("config.yaml")],
        "deepseek_harness" => {
            let paths = dsh_profile_paths(home);
            if paths.is_empty() {
                mcp_config_path("deepseek_harness", home)
                    .into_iter()
                    .collect()
            } else {
                paths
            }
        }
        _ => Vec::new(),
    }
}

/// 把某个 MCP 服务写入或移除目标工具的本地配置文件（`spec = None` 表示停用/移除）。
pub fn sync_server_to_target(
    target_id: &str,
    home: &Path,
    server_id: &str,
    spec: Option<&Value>,
) -> Result<()> {
    let _guard = lock_io();
    if let Some(s) = spec {
        validate_server_spec(s)?;
    }
    match target_id {
        "claude_code" => sync_json_mcp(
            &home.join(".claude.json"),
            "Claude Code",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Standard,
        ),
        "gemini_cli" => sync_json_mcp(
            &home.join(".gemini").join("settings.json"),
            "Gemini CLI",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Gemini,
        ),
        "antigravity" => {
            if spec.is_some_and(|s| spec_transport_type(s) == "sse") {
                return Err(Error::Config(
                    "Antigravity 不支持 SSE 类型的 MCP 服务器，请改用 http 或 stdio".into(),
                ));
            }
            sync_json_mcp(
                &home.join(".gemini").join("config").join("mcp_config.json"),
                "Antigravity",
                "mcpServers",
                server_id,
                spec,
                JsonAdapterMode::Antigravity,
            )
        }
        "workbuddy" => sync_json_mcp(
            &home.join(".workbuddy").join("mcp.json"),
            "WorkBuddy",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::WorkBuddy,
        ),
        "codebuddy_cli" => sync_json_mcp(
            &codebuddy_mcp_path(home),
            "CodeBuddy CLI",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Standard,
        ),
        "zcode" => sync_json_mcp_at(
            &home.join(".zcode").join("cli").join("config.json"),
            "ZCode",
            &["mcp", "servers"],
            server_id,
            spec,
            JsonAdapterMode::ZCode,
        ),
        "qoder_cli" => sync_json_mcp(
            &qoder_dir(home).join("settings.json"),
            "Qoder CLI",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Standard,
        ),
        "pi" => {
            if spec.is_some_and(|s| spec_transport_type(s) == "sse") {
                return Err(Error::Config("Pi 不支持 SSE 类型的 MCP 服务器".into()));
            }
            sync_json_mcp(
                &home.join(".pi").join("agent").join("mcp.json"),
                "Pi",
                "mcpServers",
                server_id,
                spec,
                JsonAdapterMode::Pi,
            )
        }
        "oh_my_pi" => sync_omp_mcp(
            &home.join(".omp").join("agent").join("mcp.json"),
            server_id,
            spec,
        ),
        "minimax_code" => sync_json_mcp(
            &home.join(".minimax").join("mcp.json"),
            "MiniMax Code",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::EnabledFlag,
        ),
        "kimi_code" => sync_json_mcp(
            &home.join(".kimi-code").join("mcp.json"),
            "Kimi Code",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Kimi,
        ),
        "github_copilot_cli" => sync_json_mcp(
            &home.join(".copilot").join("mcp-config.json"),
            "GitHub Copilot CLI",
            "mcpServers",
            server_id,
            spec,
            JsonAdapterMode::Standard,
        ),
        "opencode" => sync_opencode_mcp(&opencode_mcp_path(home), server_id, spec),
        "codex" => sync_toml_mcp(
            &home.join(".codex").join("config.toml"),
            "Codex",
            server_id,
            spec,
            false,
        ),
        "step_code" => sync_toml_mcp(
            &home.join(".stepcode").join("config.toml"),
            "Step Code",
            server_id,
            spec,
            true,
        ),
        "grok_build" => {
            let cli_dir = home.join(".grok");
            let desktop_path = grok_desktop_mcp_path(home);
            let mut touched = false;
            if cli_dir.exists() {
                sync_toml_mcp(
                    &cli_dir.join("config.toml"),
                    "Grok Build",
                    server_id,
                    spec,
                    false,
                )?;
                touched = true;
            }
            if desktop_path.exists() {
                sync_json_mcp(
                    &desktop_path,
                    "Grok Build Desktop",
                    "mcpServers",
                    server_id,
                    spec,
                    JsonAdapterMode::Standard,
                )?;
                touched = true;
            }
            if !touched && spec.is_some() {
                // 若仅勾选但两个目录均不存在，默认写入 ~/.grok/config.toml。
                sync_toml_mcp(
                    &cli_dir.join("config.toml"),
                    "Grok Build",
                    server_id,
                    spec,
                    false,
                )?;
            }
            Ok(())
        }
        "hermes" => sync_hermes_yaml(&home.join(".hermes").join("config.yaml"), server_id, spec),
        "deepseek_harness" => sync_dsh_yaml(home, server_id, spec),
        other => Err(Error::Config(format!("工具 {other} 暂不支持 MCP 同步"))),
    }
}

/// 读取目标工具当前本地配置中已存在的全部 MCP 条目（只读，不修改文件）。
pub fn read_target_servers(target_id: &str, home: &Path) -> Result<Vec<NativeMcpEntry>> {
    match target_id {
        "claude_code" => read_json_mcp(
            &home.join(".claude.json"),
            "Claude Code",
            "mcpServers",
            JsonAdapterMode::Standard,
        ),
        "gemini_cli" => read_json_mcp(
            &home.join(".gemini").join("settings.json"),
            "Gemini CLI",
            "mcpServers",
            JsonAdapterMode::Gemini,
        ),
        "antigravity" => read_json_mcp(
            &home.join(".gemini").join("config").join("mcp_config.json"),
            "Antigravity",
            "mcpServers",
            JsonAdapterMode::Antigravity,
        ),
        "workbuddy" => read_json_mcp(
            &home.join(".workbuddy").join("mcp.json"),
            "WorkBuddy",
            "mcpServers",
            JsonAdapterMode::WorkBuddy,
        ),
        "codebuddy_cli" => read_json_mcp(
            &codebuddy_mcp_path(home),
            "CodeBuddy CLI",
            "mcpServers",
            JsonAdapterMode::Standard,
        ),
        "zcode" => read_json_mcp_at(
            &home.join(".zcode").join("cli").join("config.json"),
            "ZCode",
            &["mcp", "servers"],
            JsonAdapterMode::ZCode,
        ),
        "qoder_cli" => read_json_mcp(
            &qoder_dir(home).join("settings.json"),
            "Qoder CLI",
            "mcpServers",
            JsonAdapterMode::Standard,
        ),
        "pi" => read_json_mcp(
            &home.join(".pi").join("agent").join("mcp.json"),
            "Pi",
            "mcpServers",
            JsonAdapterMode::Pi,
        ),
        "oh_my_pi" => read_omp_mcp(&home.join(".omp").join("agent").join("mcp.json")),
        "minimax_code" => read_json_mcp(
            &home.join(".minimax").join("mcp.json"),
            "MiniMax Code",
            "mcpServers",
            JsonAdapterMode::EnabledFlag,
        ),
        "kimi_code" => read_json_mcp(
            &home.join(".kimi-code").join("mcp.json"),
            "Kimi Code",
            "mcpServers",
            JsonAdapterMode::Kimi,
        ),
        "github_copilot_cli" => read_json_mcp(
            &home.join(".copilot").join("mcp-config.json"),
            "GitHub Copilot CLI",
            "mcpServers",
            JsonAdapterMode::Standard,
        ),
        "opencode" => read_opencode_mcp(&opencode_mcp_path(home)),
        "codex" => read_toml_mcp(&home.join(".codex").join("config.toml"), "Codex"),
        "step_code" => read_toml_mcp(&home.join(".stepcode").join("config.toml"), "Step Code"),
        "grok_build" => {
            let mut merged: BTreeMap<String, NativeMcpEntry> = BTreeMap::new();
            for entry in read_toml_mcp(&home.join(".grok").join("config.toml"), "Grok Build")? {
                merged.insert(entry.id.clone(), entry);
            }
            for entry in read_json_mcp(
                &grok_desktop_mcp_path(home),
                "Grok Build Desktop",
                "mcpServers",
                JsonAdapterMode::Standard,
            )? {
                merged.entry(entry.id.clone()).or_insert(entry);
            }
            Ok(merged.into_values().collect())
        }
        "hermes" => read_hermes_yaml(&home.join(".hermes").join("config.yaml")),
        "deepseek_harness" => read_dsh_yaml(home),
        _ => Ok(Vec::new()),
    }
}

/// 生成供用户一键复制的原生配置文件片段（默认输出标准 `mcpServers` JSON）。
pub fn format_target_snippet(target_id: Option<&str>, id: &str, spec: &Value) -> Value {
    let norm = normalize_server_spec(spec);
    match target_id {
        Some("opencode") => json!({ "mcp": { id: to_opencode_entry(&norm) } }),
        Some("kimi_code") => {
            json!({ "mcpServers": { id: to_native_json(&norm, JsonAdapterMode::Kimi) } })
        }
        _ => json!({ "mcpServers": { id: norm } }),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JsonAdapterMode {
    Standard,
    Gemini,
    Antigravity,
    WorkBuddy,
    ZCode,
    EnabledFlag,
    Kimi,
    Pi,
}

fn read_json_mcp(
    path: &Path,
    label: &str,
    root_key: &str,
    mode: JsonAdapterMode,
) -> Result<Vec<NativeMcpEntry>> {
    read_json_mcp_at(path, label, &[root_key], mode)
}

fn read_json_mcp_at(
    path: &Path,
    label: &str,
    root_path: &[&str],
    mode: JsonAdapterMode,
) -> Result<Vec<NativeMcpEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let (doc, _) = read_json_object(path, label)?;
    let mut current = &doc;
    for key in root_path {
        let Some(next) = current.get(*key) else {
            return Ok(Vec::new());
        };
        current = next;
    }
    let Some(servers) = current.as_object() else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for (id, raw) in servers {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        if mode == JsonAdapterMode::WorkBuddy
            && obj.get("managedBy").and_then(Value::as_str) == Some("connector")
        {
            continue;
        }
        let enabled = match mode {
            JsonAdapterMode::WorkBuddy | JsonAdapterMode::Antigravity => !obj
                .get("disabled")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            JsonAdapterMode::ZCode
            | JsonAdapterMode::EnabledFlag
            | JsonAdapterMode::Kimi
            | JsonAdapterMode::Pi => obj.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            _ => true,
        };
        let spec = from_native_json(raw, mode);
        if validate_server_spec(&spec).is_err() {
            continue;
        }
        entries.push(NativeMcpEntry {
            id: id.clone(),
            spec,
            enabled,
        });
    }
    Ok(entries)
}

fn sync_json_mcp(
    path: &Path,
    label: &str,
    root_key: &str,
    server_id: &str,
    spec: Option<&Value>,
    mode: JsonAdapterMode,
) -> Result<()> {
    sync_json_mcp_at(path, label, &[root_key], server_id, spec, mode)
}

fn sync_json_mcp_at(
    path: &Path,
    label: &str,
    root_path: &[&str],
    server_id: &str,
    spec: Option<&Value>,
    mode: JsonAdapterMode,
) -> Result<()> {
    let (mut doc, has_comments) = read_json_object(path, label)?;
    if has_comments {
        return Err(Error::Config(format!(
            "{label} 配置文件含有注释（JSONC），为避免丢失注释，请先移除注释或手动编辑：{}",
            path.display()
        )));
    }
    let path_label = root_path.join(".");
    if spec.is_none() {
        let mut cursor = &doc;
        for key in root_path {
            let Some(next) = cursor.get(*key) else {
                return Ok(());
            };
            cursor = next;
        }
        if !cursor.is_object() {
            return Ok(());
        }
    }
    let mut current = &mut doc;
    for key in root_path {
        let obj = current.as_object_mut().ok_or_else(|| {
            Error::Config(format!("{label} 配置根节点或 {path_label} 上级必须是对象"))
        })?;
        current = obj.entry((*key).to_owned()).or_insert_with(|| json!({}));
    }
    let servers = current
        .as_object_mut()
        .ok_or_else(|| Error::Config(format!("{label} 的 {path_label} 字段必须是对象")))?;

    if let Some(spec) = spec {
        let mut merged = servers
            .get(server_id)
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let obj = merged.as_object_mut().expect("object");
        if mode == JsonAdapterMode::WorkBuddy
            && obj.get("managedBy").and_then(Value::as_str) == Some("connector")
        {
            return Err(Error::Config(format!(
                "WorkBuddy 中的 {server_id} 由连接器托管，无法覆盖"
            )));
        }
        for key in STANDARD_TRANSPORT_FIELDS {
            obj.remove(*key);
        }
        if mode == JsonAdapterMode::Antigravity {
            for key in AGY_IGNORED_AUTH_FIELDS {
                obj.remove(*key);
            }
        }
        let native = to_native_json(spec, mode);
        if let Some(native_obj) = native.as_object() {
            for (k, v) in native_obj {
                obj.insert(k.clone(), v.clone());
            }
        }
        match mode {
            JsonAdapterMode::WorkBuddy | JsonAdapterMode::Antigravity => {
                obj.remove("disabled");
            }
            JsonAdapterMode::ZCode
            | JsonAdapterMode::EnabledFlag
            | JsonAdapterMode::Kimi
            | JsonAdapterMode::Pi => {
                obj.insert("enabled".into(), json!(true));
            }
            _ => {}
        }
        servers.insert(server_id.to_owned(), merged);
    } else if mode == JsonAdapterMode::WorkBuddy
        && servers
            .get(server_id)
            .and_then(|v| v.get("managedBy"))
            .and_then(Value::as_str)
            == Some("connector")
    {
        return Ok(());
    } else {
        servers.remove(server_id);
    }

    write_json_object(path, &doc)
}

fn from_native_json(native: &Value, mode: JsonAdapterMode) -> Value {
    let mut map = native.as_object().cloned().unwrap_or_default();
    if mode == JsonAdapterMode::Gemini {
        if let Some(http_url) = map.remove("httpUrl") {
            map.entry("url".to_owned()).or_insert(http_url);
            map.entry("type".to_owned())
                .or_insert_with(|| json!("http"));
        }
    }
    if mode == JsonAdapterMode::Kimi {
        if let Some(transport) = map.remove("transport") {
            map.insert("type".into(), transport);
        }
    }
    if mode == JsonAdapterMode::Antigravity {
        if let Some(v) = map.remove("enabledTools") {
            map.insert("enabled_tools".into(), v);
        }
        if let Some(v) = map.remove("disabledTools") {
            map.insert("disabled_tools".into(), v);
        }
    }
    map.remove("enabled");
    map.remove("disabled");
    let value = Value::Object(map);
    normalize_server_spec(&value)
}

fn to_native_json(spec: &Value, mode: JsonAdapterMode) -> Value {
    let norm = normalize_server_spec(spec);
    let mut map = norm.as_object().cloned().unwrap_or_default();
    let kind = spec_transport_type(&norm);

    if mode == JsonAdapterMode::Antigravity {
        for key in AGY_IGNORED_AUTH_FIELDS {
            map.remove(*key);
        }
        if let Some(v) = map.remove("enabled_tools") {
            map.insert("enabledTools".into(), v);
        }
        if let Some(v) = map.remove("disabled_tools") {
            map.insert("disabledTools".into(), v);
        }
    }
    if mode == JsonAdapterMode::Kimi {
        map.remove("type");
        if kind == "sse" {
            map.insert("transport".into(), json!("sse"));
        }
    }
    if mode == JsonAdapterMode::Gemini && kind == "http" {
        if let Some(url) = map.remove("url") {
            map.insert("httpUrl".into(), url);
        }
    }
    Value::Object(map)
}

fn read_omp_mcp(path: &Path) -> Result<Vec<NativeMcpEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let (doc, _) = read_json_object(path, "Oh My Pi")?;
    let disabled: Vec<String> = doc
        .get("disabledServers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let mut entries = read_json_mcp(path, "Oh My Pi", "mcpServers", JsonAdapterMode::Pi)?;
    for entry in &mut entries {
        if disabled.iter().any(|id| id == &entry.id) {
            entry.enabled = false;
        }
    }
    Ok(entries)
}

fn sync_omp_mcp(path: &Path, server_id: &str, spec: Option<&Value>) -> Result<()> {
    let (mut doc, has_comments) = read_json_object(path, "Oh My Pi")?;
    if has_comments {
        return Err(Error::Config(format!(
            "Oh My Pi 配置文件含有注释（JSONC），请手动编辑：{}",
            path.display()
        )));
    }
    let root = doc
        .as_object_mut()
        .ok_or_else(|| Error::Config("Oh My Pi 配置根节点必须是对象".into()))?;
    let servers = root
        .entry("mcpServers".to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| Error::Config("Oh My Pi mcpServers 必须是对象".into()))?;

    if let Some(spec) = spec {
        if spec_transport_type(spec) == "sse" {
            return Err(Error::Config(
                "Oh My Pi 不支持 SSE 类型的 MCP 服务器".into(),
            ));
        }
        let mut entry = servers
            .get(server_id)
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let obj = entry.as_object_mut().expect("object");
        for k in STANDARD_TRANSPORT_FIELDS {
            obj.remove(*k);
        }
        if let Some(native) = to_native_json(spec, JsonAdapterMode::Pi).as_object() {
            for (k, v) in native {
                obj.insert(k.clone(), v.clone());
            }
        }
        obj.insert("enabled".into(), json!(true));
        servers.insert(server_id.to_owned(), entry);
        remove_from_string_list(root, "disabledServers", server_id);
    } else {
        servers.remove(server_id);
        remove_from_string_list(root, "enabledServers", server_id);
    }
    write_json_object(path, &doc)
}

fn remove_from_string_list(root: &mut Map<String, Value>, key: &str, target: &str) {
    if let Some(arr) = root.get_mut(key).and_then(Value::as_array_mut) {
        arr.retain(|v| v.as_str() != Some(target));
    }
}

fn read_opencode_mcp(path: &Path) -> Result<Vec<NativeMcpEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let (doc, _) = read_json_object(path, "OpenCode")?;
    let Some(map) = doc.get("mcp").and_then(Value::as_object) else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for (id, raw) in map {
        let Some(obj) = raw.as_object() else {
            continue;
        };
        let enabled = obj.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let spec = from_opencode_entry(obj);
        if validate_server_spec(&spec).is_err() {
            continue;
        }
        entries.push(NativeMcpEntry {
            id: id.clone(),
            spec,
            enabled,
        });
    }
    Ok(entries)
}

fn sync_opencode_mcp(path: &Path, server_id: &str, spec: Option<&Value>) -> Result<()> {
    let (mut doc, has_comments) = read_json_object(path, "OpenCode")?;
    if has_comments {
        return Err(Error::Config(format!(
            "OpenCode 配置文件为 JSONC 且含注释，为防止丢失注释请手动修改：{}",
            path.display()
        )));
    }
    let root = doc
        .as_object_mut()
        .ok_or_else(|| Error::Config("OpenCode 配置根节点必须是对象".into()))?;
    let mcp = root
        .entry("mcp".to_owned())
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| Error::Config("OpenCode mcp 字段必须是对象".into()))?;

    if let Some(spec) = spec {
        let mut merged = mcp
            .get(server_id)
            .cloned()
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        let obj = merged.as_object_mut().expect("object");
        for key in ["type", "command", "environment", "env", "url", "headers"] {
            obj.remove(key);
        }
        let native = to_opencode_entry(spec);
        if let Some(native_obj) = native.as_object() {
            for (k, v) in native_obj {
                obj.insert(k.clone(), v.clone());
            }
        }
        mcp.insert(server_id.to_owned(), merged);
    } else {
        mcp.remove(server_id);
    }
    write_json_object(path, &doc)
}

fn to_opencode_entry(spec: &Value) -> Value {
    let norm = normalize_server_spec(spec);
    let mut out = Map::new();
    match spec_transport_type(&norm) {
        "stdio" => {
            out.insert("type".into(), json!("local"));
            let mut cmd_arr = Vec::new();
            if let Some(cmd) = norm.get("command").and_then(Value::as_str) {
                cmd_arr.push(json!(cmd));
            }
            if let Some(args) = norm.get("args").and_then(Value::as_array) {
                cmd_arr.extend(args.iter().cloned());
            }
            out.insert("command".into(), Value::Array(cmd_arr));
            if let Some(env) = norm.get("env").and_then(Value::as_object) {
                if !env.is_empty() {
                    out.insert("environment".into(), Value::Object(env.clone()));
                }
            }
            out.insert("enabled".into(), json!(true));
        }
        _ => {
            out.insert("type".into(), json!("remote"));
            if let Some(url) = norm.get("url") {
                out.insert("url".into(), url.clone());
            }
            if let Some(headers) = norm.get("headers").and_then(Value::as_object) {
                if !headers.is_empty() {
                    out.insert("headers".into(), Value::Object(headers.clone()));
                }
            }
            out.insert("enabled".into(), json!(true));
        }
    }
    Value::Object(out)
}

fn from_opencode_entry(obj: &Map<String, Value>) -> Value {
    let mut out = Map::new();
    let kind = obj.get("type").and_then(Value::as_str).unwrap_or("");
    if kind == "local" || (kind.is_empty() && obj.contains_key("command")) {
        out.insert("type".into(), json!("stdio"));
        if let Some(arr) = obj.get("command").and_then(Value::as_array) {
            if let Some(first) = arr.first() {
                out.insert("command".into(), first.clone());
            }
            if arr.len() > 1 {
                out.insert("args".into(), Value::Array(arr[1..].to_vec()));
            }
        } else if let Some(cmd) = obj.get("command") {
            out.insert("command".into(), cmd.clone());
        }
        if let Some(env) = obj.get("environment").or_else(|| obj.get("env")) {
            out.insert("env".into(), env.clone());
        }
    } else {
        let inferred = if kind == "sse" { "sse" } else { "http" };
        out.insert("type".into(), json!(inferred));
        if let Some(url) = obj.get("url") {
            out.insert("url".into(), url.clone());
        }
        if let Some(headers) = obj.get("headers") {
            out.insert("headers".into(), headers.clone());
        }
    }
    Value::Object(out)
}

fn read_toml_mcp(path: &Path, label: &str) -> Result<Vec<NativeMcpEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let doc = read_toml_doc(path, label)?;
    let Some(servers) = doc.get("mcp_servers").and_then(|i| i.as_table_like()) else {
        return Ok(Vec::new());
    };
    let mut entries = Vec::new();
    for (id, item) in servers.iter() {
        let Some(table) = item.as_table_like() else {
            continue;
        };
        let enabled = table
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);
        let spec = toml_table_to_spec(table);
        if validate_server_spec(&spec).is_err() {
            continue;
        }
        entries.push(NativeMcpEntry {
            id: id.to_owned(),
            spec,
            enabled,
        });
    }
    Ok(entries)
}

fn sync_toml_mcp(
    path: &Path,
    label: &str,
    server_id: &str,
    spec: Option<&Value>,
    stepcode_transport_key: bool,
) -> Result<()> {
    let mut doc = read_toml_doc(path, label)?;
    if let Some(spec) = spec {
        let norm = normalize_server_spec(spec);
        let mcp_servers = doc
            .entry("mcp_servers")
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        let servers_table = mcp_servers
            .as_table_mut()
            .ok_or_else(|| Error::Config(format!("{label} 的 mcp_servers 必须是 TOML 表")))?;
        let entry_item = servers_table
            .entry(server_id)
            .or_insert_with(|| toml_edit::Item::Table(toml_edit::Table::new()));
        let table = entry_item.as_table_mut().ok_or_else(|| {
            Error::Config(format!("{label} 的 mcp_servers.{server_id} 必须是 TOML 表"))
        })?;

        for key in [
            "type",
            "transport",
            "command",
            "args",
            "cwd",
            "env",
            "url",
            "http_headers",
            "headers",
        ] {
            table.remove(key);
        }

        match spec_transport_type(&norm) {
            "stdio" => {
                if !stepcode_transport_key {
                    table.insert("type", toml_edit::value("stdio"));
                }
                if let Some(cmd) = norm.get("command").and_then(Value::as_str) {
                    table.insert("command", toml_edit::value(cmd));
                }
                if let Some(args) = norm.get("args").and_then(Value::as_array) {
                    let mut arr = toml_edit::Array::new();
                    for a in args {
                        if let Some(s) = a.as_str() {
                            arr.push(s);
                        }
                    }
                    if !arr.is_empty() {
                        table.insert("args", toml_edit::value(arr));
                    }
                }
                if let Some(cwd) = norm.get("cwd").and_then(Value::as_str) {
                    if !cwd.trim().is_empty() {
                        table.insert("cwd", toml_edit::value(cwd));
                    }
                }
                if let Some(env) = norm.get("env").and_then(Value::as_object) {
                    if !env.is_empty() {
                        let mut env_tbl = toml_edit::InlineTable::new();
                        for (k, v) in env {
                            if let Some(s) = v.as_str() {
                                env_tbl.insert(k, toml_edit::Value::from(s));
                            }
                        }
                        table.insert("env", toml_edit::value(env_tbl));
                    }
                }
            }
            kind => {
                if stepcode_transport_key {
                    if kind == "sse" {
                        table.insert("transport", toml_edit::value("sse"));
                    }
                } else {
                    table.insert("type", toml_edit::value(kind));
                }
                if let Some(url) = norm.get("url").and_then(Value::as_str) {
                    table.insert("url", toml_edit::value(url));
                }
                if let Some(headers) = norm.get("headers").and_then(Value::as_object) {
                    if !headers.is_empty() {
                        let mut hdr_tbl = toml_edit::InlineTable::new();
                        for (k, v) in headers {
                            if let Some(s) = v.as_str() {
                                hdr_tbl.insert(k, toml_edit::Value::from(s));
                            }
                        }
                        table.insert("http_headers", toml_edit::value(hdr_tbl));
                    }
                }
            }
        }
        table.remove("enabled");
    } else if let Some(servers_table) = doc.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        servers_table.remove(server_id);
    }

    write_toml_doc(path, &doc)
}

fn toml_table_to_spec(table: &dyn toml_edit::TableLike) -> Value {
    let mut map = Map::new();
    let explicit = table
        .get("type")
        .or_else(|| table.get("transport"))
        .and_then(|v| v.as_str());
    if let Some(t) = explicit {
        map.insert("type".into(), json!(t));
    }
    if let Some(cmd) = table.get("command").and_then(|v| v.as_str()) {
        map.insert("command".into(), json!(cmd));
    }
    if let Some(args) = table.get("args").and_then(|v| v.as_array()) {
        let arr: Vec<Value> = args
            .iter()
            .filter_map(|i| i.as_str().map(|s| json!(s)))
            .collect();
        if !arr.is_empty() {
            map.insert("args".into(), Value::Array(arr));
        }
    }
    if let Some(cwd) = table.get("cwd").and_then(|v| v.as_str()) {
        map.insert("cwd".into(), json!(cwd));
    }
    if let Some(env) = table.get("env").and_then(|i| i.as_table_like()) {
        let mut env_map = Map::new();
        for (k, v) in env.iter() {
            if let Some(s) = v.as_str() {
                env_map.insert(k.to_owned(), json!(s));
            }
        }
        if !env_map.is_empty() {
            map.insert("env".into(), Value::Object(env_map));
        }
    }
    if let Some(url) = table.get("url").and_then(|v| v.as_str()) {
        map.insert("url".into(), json!(url));
    }
    if let Some(headers) = table
        .get("http_headers")
        .or_else(|| table.get("headers"))
        .and_then(|i| i.as_table_like())
    {
        let mut hdr_map = Map::new();
        for (k, v) in headers.iter() {
            if let Some(s) = v.as_str() {
                hdr_map.insert(k.to_owned(), json!(s));
            }
        }
        if !hdr_map.is_empty() {
            map.insert("headers".into(), Value::Object(hdr_map));
        }
    }
    normalize_server_spec(&Value::Object(map))
}

/// 轻量化 Hermes `config.yaml` 的 `mcp_servers:` 块读取与无损更新（只动目标 server 子块）。
fn read_hermes_yaml(path: &Path) -> Result<Vec<NativeMcpEntry>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let text = fs::read_to_string(path)?;
    let mut entries = Vec::new();
    let mut in_root = false;
    let mut current_id: Option<String> = None;
    let mut current_map = Map::new();
    let mut current_enabled = true;

    let flush = |id: &mut Option<String>,
                 map: &mut Map<String, Value>,
                 enabled: &mut bool,
                 out: &mut Vec<NativeMcpEntry>| {
        if let Some(server_id) = id.take() {
            let spec = normalize_server_spec(&Value::Object(std::mem::take(map)));
            if validate_server_spec(&spec).is_ok() {
                out.push(NativeMcpEntry {
                    id: server_id,
                    spec,
                    enabled: *enabled,
                });
            }
            *enabled = true;
        }
    };

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indent = raw.chars().take_while(|c| *c == ' ').count();
        if indent == 0 {
            flush(
                &mut current_id,
                &mut current_map,
                &mut current_enabled,
                &mut entries,
            );
            in_root = trimmed == "mcp_servers:" || trimmed.starts_with("mcp_servers: ");
            continue;
        }
        if !in_root {
            continue;
        }
        if indent == 2 && trimmed.ends_with(':') {
            flush(
                &mut current_id,
                &mut current_map,
                &mut current_enabled,
                &mut entries,
            );
            let name = trimmed
                .trim_end_matches(':')
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !name.is_empty() {
                current_id = Some(name.to_owned());
            }
            continue;
        }
        if indent == 4 && current_id.is_some() {
            if let Some((k, v)) = trimmed.split_once(':') {
                let key = k.trim();
                let val = v.trim();
                match key {
                    "command" | "url" => {
                        current_map.insert(key.into(), json!(unquote_yaml(val)));
                    }
                    "transport" if unquote_yaml(val) == "sse" => {
                        current_map.insert("type".into(), json!("sse"));
                    }
                    "enabled" => {
                        current_enabled = val != "false";
                    }
                    "args" if val.starts_with('[') && val.ends_with(']') => {
                        if let Ok(parsed) = serde_json::from_str::<Value>(val) {
                            current_map.insert("args".into(), parsed);
                        }
                    }
                    _ => {}
                }
            }
        }
    }
    flush(
        &mut current_id,
        &mut current_map,
        &mut current_enabled,
        &mut entries,
    );
    Ok(entries)
}

fn sync_hermes_yaml(path: &Path, server_id: &str, spec: Option<&Value>) -> Result<()> {
    let existing = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(Error::Io(e)),
    };
    let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();

    // 匹配顶层 `mcp_servers:` 键（兼容 `mcp_servers: {}` 与行尾注释），避免追加第二个同名顶层键破坏 YAML。
    let root_idx = lines.iter().position(|l| {
        if l.starts_with(' ') || l.starts_with('\t') {
            return false;
        }
        let without_comment = l.split('#').next().unwrap_or("").trim();
        without_comment == "mcp_servers:" || without_comment.starts_with("mcp_servers:")
    });
    if let Some(start) = root_idx {
        let after_colon = lines[start]
            .split_once(':')
            .map(|(_, rest)| rest.split('#').next().unwrap_or("").trim())
            .unwrap_or("");
        if after_colon == "{}" || after_colon == "null" || after_colon == "~" {
            lines[start] = "mcp_servers:".into();
        } else if !after_colon.is_empty() {
            return Err(Error::Config(format!(
                "Hermes 配置文件中的 mcp_servers 使用了行内对象写法，为防止损坏配置请先展开为多行 YAML：{}",
                path.display()
            )));
        }
    }
    let block_end = root_idx.map(|start| {
        lines[start + 1..]
            .iter()
            .position(|l| {
                let t = l.trim();
                !t.is_empty() && !t.starts_with('#') && !l.starts_with(' ') && !l.starts_with('\t')
            })
            .map(|rel| start + 1 + rel)
            .unwrap_or(lines.len())
    });

    // 若已存在目标条目子块：删除操作整块移除；更新操作保留未覆盖的额外字段（如 cwd / timeout）与注释。
    let mut preserved_extra: Vec<String> = Vec::new();
    if let (Some(start), Some(end)) = (root_idx, block_end) {
        if lines[start + 1..end]
            .iter()
            .any(|l| l.starts_with('\t') && !l.trim().is_empty() && !l.trim().starts_with('#'))
        {
            return Err(Error::Config(format!(
                "Hermes 配置文件中存在 Tab 缩进，为防止损坏 YAML 请先改为空格缩进：{}",
                path.display()
            )));
        }
        let mut cursor = start + 1;
        let mut target_range = None;
        while cursor < end {
            let line = &lines[cursor];
            let indent = line.chars().take_while(|c| *c == ' ').count();
            let uncommented = line.split('#').next().unwrap_or("").trim();
            if indent == 2 && uncommented.ends_with(':') {
                let name = uncommented
                    .trim_end_matches(':')
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'');
                if name == server_id {
                    let mut sub_end = cursor + 1;
                    while sub_end < end {
                        let next_line = &lines[sub_end];
                        let nt = next_line.trim();
                        let ni = next_line.chars().take_while(|c| *c == ' ').count();
                        if !nt.is_empty() && !nt.starts_with('#') && ni <= 2 {
                            break;
                        }
                        sub_end += 1;
                    }
                    target_range = Some(cursor..sub_end);
                    break;
                }
            }
            cursor += 1;
        }
        if let Some(range) = target_range {
            if spec.is_some() {
                let mut skip_nested = false;
                for old_line in &lines[range.start + 1..range.end] {
                    let nt = old_line.trim();
                    let ni = old_line.chars().take_while(|c| *c == ' ').count();
                    if nt.is_empty() {
                        continue;
                    }
                    if ni == 4 {
                        let key = nt.split_once(':').map(|(k, _)| k.trim()).unwrap_or("");
                        skip_nested = matches!(
                            key,
                            "command"
                                | "args"
                                | "env"
                                | "url"
                                | "transport"
                                | "headers"
                                | "enabled"
                        );
                        if !skip_nested {
                            preserved_extra.push(old_line.clone());
                        }
                    } else if (ni > 4 && !skip_nested) || nt.starts_with('#') {
                        preserved_extra.push(old_line.clone());
                    }
                }
            }
            lines.drain(range);
        }
    }

    if let Some(spec) = spec {
        let mut rendered = render_hermes_server_block(server_id, spec);
        rendered.extend(preserved_extra);
        if let Some(start) = root_idx {
            lines.splice(start + 1..start + 1, rendered);
        } else {
            if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
                lines.push(String::new());
            }
            lines.push("mcp_servers:".into());
            lines.extend(rendered);
        }
    }

    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    super::io::atomic_write_private(path, out.as_bytes())
}

fn render_hermes_server_block(server_id: &str, spec: &Value) -> Vec<String> {
    let norm = normalize_server_spec(spec);
    let mut out = vec![format!("  {}:", quote_yaml_key(server_id))];
    match spec_transport_type(&norm) {
        "stdio" => {
            if let Some(cmd) = norm.get("command").and_then(Value::as_str) {
                out.push(format!("    command: {}", quote_yaml_scalar(cmd)));
            }
            if let Some(args) = norm.get("args").and_then(Value::as_array) {
                if !args.is_empty() {
                    out.push(format!(
                        "    args: {}",
                        serde_json::to_string(args).unwrap_or_else(|_| "[]".into())
                    ));
                }
            }
            if let Some(env) = norm.get("env").and_then(Value::as_object) {
                if !env.is_empty() {
                    out.push("    env:".into());
                    for (k, v) in env {
                        if let Some(s) = v.as_str() {
                            out.push(format!(
                                "      {}: {}",
                                quote_yaml_key(k),
                                quote_yaml_scalar(s)
                            ));
                        }
                    }
                }
            }
        }
        kind => {
            if let Some(url) = norm.get("url").and_then(Value::as_str) {
                out.push(format!("    url: {}", quote_yaml_scalar(url)));
            }
            if kind == "sse" {
                out.push("    transport: sse".into());
            }
            if let Some(headers) = norm.get("headers").and_then(Value::as_object) {
                if !headers.is_empty() {
                    out.push("    headers:".into());
                    for (k, v) in headers {
                        if let Some(s) = v.as_str() {
                            out.push(format!(
                                "      {}: {}",
                                quote_yaml_key(k),
                                quote_yaml_scalar(s)
                            ));
                        }
                    }
                }
            }
        }
    }
    out.push("    enabled: true".into());
    out
}

/// DeepSeek Harness 的 `cordis.patch.yml` 读取（提取 `@deepseek-ai/dsh-mcp-client` 项）。
fn read_dsh_yaml(home: &Path) -> Result<Vec<NativeMcpEntry>> {
    let mut merged: BTreeMap<String, NativeMcpEntry> = BTreeMap::new();
    for path in dsh_profile_paths(home) {
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let mut current_name: Option<String> = None;
        let mut current_map = Map::new();
        let mut is_mcp_block = false;

        let flush = |is_mcp: &mut bool,
                     name: &mut Option<String>,
                     map: &mut Map<String, Value>,
                     out: &mut BTreeMap<String, NativeMcpEntry>| {
            if *is_mcp {
                if let Some(id) = name.take() {
                    let spec = normalize_server_spec(&Value::Object(std::mem::take(map)));
                    if validate_server_spec(&spec).is_ok() {
                        out.entry(id.clone()).or_insert(NativeMcpEntry {
                            id,
                            spec,
                            enabled: true,
                        });
                    }
                }
            }
            *is_mcp = false;
            *name = None;
            map.clear();
        };

        for raw in text.lines() {
            let trimmed = raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed.starts_with("- ") {
                flush(
                    &mut is_mcp_block,
                    &mut current_name,
                    &mut current_map,
                    &mut merged,
                );
            }
            if trimmed.contains("@deepseek-ai/dsh-mcp-client") {
                is_mcp_block = true;
            }
            if is_mcp_block {
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim();
                    let val = unquote_yaml(v.trim());
                    match key {
                        "serverName" => current_name = Some(val),
                        "transport" => {
                            current_map.insert("type".into(), json!(val));
                        }
                        "command" | "url" => {
                            current_map.insert(key.into(), json!(val));
                        }
                        "args" if v.trim().starts_with('[') => {
                            if let Ok(parsed) = serde_json::from_str::<Value>(v.trim()) {
                                current_map.insert("args".into(), parsed);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        flush(
            &mut is_mcp_block,
            &mut current_name,
            &mut current_map,
            &mut merged,
        );
    }
    Ok(merged.into_values().collect())
}

/// DeepSeek Harness 保守同步：避免盲目重写复杂 Cordis 配置；以标记注释包裹由 BYOK 管理的块。
fn sync_dsh_yaml(home: &Path, server_id: &str, spec: Option<&Value>) -> Result<()> {
    let paths = dsh_profile_paths(home);
    let targets = if paths.is_empty() {
        vec![mcp_config_path("deepseek_harness", home)
            .ok_or_else(|| Error::Config("无法定位 DeepSeek Harness 配置路径".into()))?]
    } else {
        paths
    };

    let start_mark = format!("# byok-mcp-start:{server_id}");
    let end_mark = format!("# byok-mcp-end:{server_id}");

    for path in targets {
        let existing = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(Error::Io(e)),
        };
        let mut lines: Vec<String> = existing.lines().map(str::to_owned).collect();
        if let (Some(s), Some(e)) = (
            lines.iter().position(|l| l.trim() == start_mark),
            lines.iter().position(|l| l.trim() == end_mark),
        ) {
            if s <= e {
                lines.drain(s..=e);
            }
        }
        if let Some(spec) = spec {
            // 若原有非注释、非空顶层行不是 YAML 序列项（如对象 mapping 或 flow list），拒绝盲目追加以免损坏配置。
            let non_sequence_root = lines.iter().any(|l| {
                let t = l.trim();
                !t.is_empty()
                    && !t.starts_with('#')
                    && !l.starts_with(' ')
                    && !l.starts_with('\t')
                    && !t.starts_with("- ")
                    && t != "-"
            });
            if non_sequence_root {
                return Err(Error::Config(format!(
                    "DeepSeek Harness 配置文件根节点不是 YAML 序列，为防止损坏配置请手动编辑：{}",
                    path.display()
                )));
            }
            let norm = normalize_server_spec(spec);
            let mut block = vec![
                start_mark.clone(),
                "- name: \"@deepseek-ai/dsh-mcp-client\"".to_owned(),
                "  config:".to_owned(),
                format!("    serverName: {}", quote_yaml_scalar(server_id)),
                format!(
                    "    transport: {}",
                    quote_yaml_scalar(spec_transport_type(&norm))
                ),
            ];
            match spec_transport_type(&norm) {
                "stdio" => {
                    if let Some(cmd) = norm.get("command").and_then(Value::as_str) {
                        block.push(format!("    command: {}", quote_yaml_scalar(cmd)));
                    }
                    if let Some(args) = norm.get("args").and_then(Value::as_array) {
                        block.push(format!(
                            "    args: {}",
                            serde_json::to_string(args).unwrap_or_else(|_| "[]".into())
                        ));
                    }
                    if let Some(env) = norm.get("env").and_then(Value::as_object) {
                        if !env.is_empty() {
                            block.push("    env:".into());
                            for (k, v) in env {
                                if let Some(s) = v.as_str() {
                                    block.push(format!(
                                        "      {}: {}",
                                        quote_yaml_key(k),
                                        quote_yaml_scalar(s)
                                    ));
                                }
                            }
                        }
                    }
                }
                _ => {
                    if let Some(url) = norm.get("url").and_then(Value::as_str) {
                        block.push(format!("    url: {}", quote_yaml_scalar(url)));
                    }
                    if let Some(headers) = norm.get("headers").and_then(Value::as_object) {
                        if !headers.is_empty() {
                            block.push("    headers:".into());
                            for (k, v) in headers {
                                if let Some(s) = v.as_str() {
                                    block.push(format!(
                                        "      {}: {}",
                                        quote_yaml_key(k),
                                        quote_yaml_scalar(s)
                                    ));
                                }
                            }
                        }
                    }
                }
            }
            block.push(end_mark.clone());
            if !lines.is_empty() && !lines.last().is_some_and(String::is_empty) {
                lines.push(String::new());
            }
            lines.extend(block);
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        super::io::atomic_write_private(&path, out.as_bytes())?;
    }
    Ok(())
}

fn unquote_yaml(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        if trimmed.starts_with('"') {
            serde_json::from_str::<String>(trimmed)
                .unwrap_or_else(|_| trimmed[1..trimmed.len() - 1].to_owned())
        } else {
            trimmed[1..trimmed.len() - 1].replace("''", "'")
        }
    } else {
        trimmed.to_owned()
    }
}

fn quote_yaml_key(key: &str) -> String {
    if key
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        && !key.is_empty()
    {
        key.to_owned()
    } else {
        serde_json::to_string(key).unwrap_or_else(|_| format!("\"{key}\""))
    }
}

fn quote_yaml_scalar(val: &str) -> String {
    serde_json::to_string(val).unwrap_or_else(|_| format!("\"{val}\""))
}
