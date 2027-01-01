//! MCP 服务器标识与连接定义校验。

use serde_json::Value;

use crate::{Error, Result};

/// 校验 MCP 服务器 ID（用作配置文件中的键名）。
pub fn validate_server_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Config("MCP 服务器标识不能为空".into()));
    }
    if trimmed.len() > 128 {
        return Err(Error::Config(
            "MCP 服务器标识长度不能超过 128 个字符".into(),
        ));
    }
    if trimmed.eq_ignore_ascii_case("ignored") {
        return Err(Error::Config("MCP 服务器标识不能使用保留名 ignored".into()));
    }
    if trimmed
        .chars()
        .any(|c| c.is_control() || matches!(c, '/' | '\\' | '\0'))
    {
        return Err(Error::Config(
            "MCP 服务器标识不能包含路径分隔符或控制字符".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

/// 基础校验：支持 `stdio` / `http` / `sse`；缺省 `type` 时按有 `url` 推 `http`、否则 `stdio`。
pub fn validate_server_spec(spec: &Value) -> Result<()> {
    if !spec.is_object() {
        return Err(Error::Config("MCP 连接定义必须是 JSON 对象".into()));
    }
    let explicit = spec.get("type").and_then(Value::as_str);
    if let Some(t) = explicit {
        if !matches!(t, "stdio" | "http" | "sse" | "streamable-http") {
            return Err(Error::Config(
                "MCP 传输类型必须是 stdio、http 或 sse".into(),
            ));
        }
    }
    match spec_transport_type(spec) {
        "stdio" => {
            let cmd = spec.get("command").and_then(Value::as_str).unwrap_or("");
            if cmd.trim().is_empty() {
                return Err(Error::Config("stdio 类型的 MCP 缺少 command 字段".into()));
            }
            if let Some(args) = spec.get("args") {
                if !args
                    .as_array()
                    .is_some_and(|arr| arr.iter().all(Value::is_string))
                {
                    return Err(Error::Config("args 字段必须是字符串数组".into()));
                }
            }
            if let Some(env) = spec.get("env") {
                if !env
                    .as_object()
                    .is_some_and(|obj| obj.values().all(Value::is_string))
                {
                    return Err(Error::Config("env 字段必须是字符串键值对象".into()));
                }
            }
        }
        "http" | "sse" => {
            let url = spec.get("url").and_then(Value::as_str).unwrap_or("");
            if url.trim().is_empty() {
                return Err(Error::Config("远程 MCP 缺少 url 字段".into()));
            }
            if let Some(headers) = spec.get("headers") {
                if !headers
                    .as_object()
                    .is_some_and(|obj| obj.values().all(Value::is_string))
                {
                    return Err(Error::Config("headers 字段必须是字符串键值对象".into()));
                }
            }
        }
        _ => {
            return Err(Error::Config(
                "MCP 传输类型必须是 stdio、http 或 sse".into(),
            ));
        }
    }
    Ok(())
}

/// 推断统一传输类型，与 CC Switch 保持一致：显式缺省或写为 stdio 但只有 url 时视为 http。
pub fn spec_transport_type(spec: &Value) -> &'static str {
    let has = |key: &str| {
        spec.get(key)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty())
    };
    match spec.get("type").and_then(Value::as_str) {
        Some("sse") => "sse",
        Some("http") | Some("streamable-http") => "http",
        Some("stdio") | None if !has("command") && has("url") => "http",
        _ => "stdio",
    }
}

/// 规范化统一连接定义（补齐 `type`，将 `streamable-http` 归一化为 `http`）。
pub fn normalize_server_spec(spec: &Value) -> Value {
    let mut normalized = spec.clone();
    if let Some(obj) = normalized.as_object_mut() {
        let kind = spec_transport_type(spec);
        obj.insert("type".into(), Value::String(kind.into()));
        obj.remove("enabled");
        obj.remove("disabled");
    }
    normalized
}

/// 提取精简的传输字段用于比较两个 MCP 定义是否等价（忽略各工具私有扩展字段）。
pub fn transport_signature(spec: &Value) -> Value {
    let norm = normalize_server_spec(spec);
    let mut map = serde_json::Map::new();
    if let Some(obj) = norm.as_object() {
        for key in ["type", "command", "args", "env", "url", "headers", "cwd"] {
            if let Some(val) = obj.get(key) {
                if val.is_object() && val.as_object().is_some_and(|o| o.is_empty()) {
                    continue;
                }
                if val.is_array() && val.as_array().is_some_and(|a| a.is_empty()) {
                    continue;
                }
                map.insert(key.into(), val.clone());
            }
        }
    }
    Value::Object(map)
}

/// 生成供界面列表副标题展示的单行命令或 URL 摘要。
pub fn spec_summary(spec: &Value) -> String {
    match spec_transport_type(spec) {
        "http" | "sse" => spec
            .get("url")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        _ => {
            let cmd = spec.get("command").and_then(Value::as_str).unwrap_or("");
            let args: Vec<&str> = spec
                .get("args")
                .and_then(Value::as_array)
                .map(|arr| arr.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            if args.is_empty() {
                cmd.to_owned()
            } else {
                format!("{cmd} {}", args.join(" "))
            }
        }
    }
}
