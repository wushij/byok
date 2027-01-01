//! CodeBuddy 适配器：同时兼容 CodeBuddy IDE/插件（`CodeBuddyExtension/Data`）
//! 与 CodeBuddy CLI（`~/.codebuddy/projects/**/*.jsonl`）。
//!
//! 两者均采用含缓存的总输入语义（`1`），写入前统一归一化为净输入并保留缓存读写明细。

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use crate::{
    external_usage::{
        adapters::{collect_ext, SourceSyncStats},
        cursor::{file_meta, read_jsonl_incremental},
        normalize::{
            match_pricing_key, normalize_fresh_input, parse_timestamp_ms, resolve_model_name,
        },
    },
    store::{now_ms, ExternalSyncCursor, NewExternalUsageRow, Store},
    Result,
};

const MODEL_LOOKUP_MESSAGES: usize = 3;

/// 返回 CodeBuddy IDE/插件的 `CodeBuddyExtension/Data` 根目录。
pub fn ide_data_root(home: &Path, local_app: Option<&Path>) -> PathBuf {
    if let Some(local) = local_app {
        let candidate = local.join("CodeBuddyExtension").join("Data");
        if candidate.exists() {
            return candidate;
        }
    }
    let fallback_base = if cfg!(target_os = "macos") {
        home.join("Library").join("Application Support")
    } else if cfg!(target_os = "windows") {
        home.join("AppData").join("Local")
    } else {
        home.join(".local").join("share")
    };
    fallback_base.join("CodeBuddyExtension").join("Data")
}

/// 枚举所有 CodeBuddy IDE 会话目录（`history/<workspace>/<conversation>/index.json`）。
pub fn collect_ide_conversations(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for account in subdirs(root) {
        for ide in subdirs(&account) {
            for scope in subdirs(&ide) {
                for workspace in subdirs(&scope.join("history")) {
                    for conversation in subdirs(&workspace) {
                        let index = conversation.join("index.json");
                        if index.is_file() {
                            out.push(index);
                        }
                    }
                }
            }
        }
    }
    out.sort();
    out
}

pub async fn sync(
    store: &Store,
    home: &Path,
    local_app: Option<&Path>,
    hash_map: &BTreeMap<String, String>,
    pricing_keys: &[String],
) -> Result<SourceSyncStats> {
    let mut stats = SourceSyncStats::default();
    let pricing_refs: Vec<&str> = pricing_keys.iter().map(String::as_str).collect();

    let ide_root = ide_data_root(home, local_app);
    if ide_root.is_dir() {
        sync_ide_root(store, &ide_root, hash_map, &pricing_refs, &mut stats).await?;
    }
    let cli_root = home.join(".codebuddy").join("projects");
    if cli_root.is_dir() {
        sync_cli_root(store, &cli_root, hash_map, &pricing_refs, &mut stats).await?;
    }
    Ok(stats)
}

async fn sync_ide_root(
    store: &Store,
    root: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
    stats: &mut SourceSyncStats,
) -> Result<()> {
    let files = collect_ide_conversations(root);
    let mut workspace_cache: BTreeMap<PathBuf, Value> = BTreeMap::new();
    let cursors = store
        .external_sync_cursors_for_source("codebuddy_cli")
        .await?;

    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let Ok((modified_ms, file_size)) = file_meta(&path) else {
            continue;
        };
        let prev = cursors.get(&path_str);
        if prev.is_some_and(|c| c.last_modified_ms == modified_ms && c.last_file_size == file_size)
        {
            continue;
        }
        let Some(index) = read_regular_json_capped(&path) else {
            continue;
        };
        let Some(conversation_dir) = path.parent() else {
            continue;
        };
        let Some(workspace_dir) = conversation_dir.parent() else {
            continue;
        };
        let conv_id = conversation_dir
            .file_name()
            .and_then(|v| v.to_str())
            .unwrap_or("unknown");
        let workspace_index = workspace_cache
            .entry(workspace_dir.to_path_buf())
            .or_insert_with(|| {
                read_regular_json_capped(&workspace_dir.join("index.json")).unwrap_or(Value::Null)
            });

        let rows = parse_ide_requests(
            &index,
            conversation_dir,
            conv_id,
            workspace_index,
            &path_str,
            modified_ms,
            hash_map,
            pricing_refs,
        );
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "codebuddy_cli".into(),
            last_modified_ms: modified_ms,
            last_file_size: file_size,
            last_line_offset: 0,
            last_byte_offset: Some(file_size),
            last_tail_fingerprint: None,
            parser_state_json: None,
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, false, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn parse_ide_requests(
    index: &Value,
    conversation_dir: &Path,
    conv_id: &str,
    workspace_index: &Value,
    path_str: &str,
    fallback_ms: i64,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
) -> Vec<NewExternalUsageRow> {
    let Some(requests) = index.get("requests").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for request in requests {
        if request.get("state").and_then(Value::as_str) != Some("complete") {
            continue;
        }
        let Some(usage) = request.get("usage").and_then(Value::as_object) else {
            continue;
        };
        let input_tokens = usage
            .get("inputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let output_tokens = usage
            .get("outputTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cache_read = usage
            .get("cacheTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let cache_write = usage
            .get("cachedWriteTokens")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let fresh_input = normalize_fresh_input(1, input_tokens, cache_read, cache_write);
        if fresh_input == 0 && output_tokens == 0 && cache_read == 0 && cache_write == 0 {
            continue;
        }
        let Some(req_id) = request
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
        else {
            continue;
        };
        let req_type = request.get("type").and_then(Value::as_str).unwrap_or("");
        let raw_model = message_model(conversation_dir, request)
            .or_else(|| selected_model(workspace_index, conv_id, req_type))
            .unwrap_or_else(|| "unknown".into());
        let model_id = resolve_model_name(&raw_model, hash_map);
        let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
        let created_at_ms = request
            .get("startedAt")
            .and_then(parse_timestamp_ms)
            .unwrap_or(fallback_ms);
        let total_tokens = fresh_input
            .saturating_add(cache_read)
            .saturating_add(cache_write)
            .saturating_add(output_tokens);
        let entry_id = format!("codebuddy_ide:{conv_id}:{req_id}");
        rows.push(NewExternalUsageRow {
            entry_id: entry_id.clone(),
            semantic_id: format!(
                "codebuddy_ide:{conv_id}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{}",
                created_at_ms / 1000
            ),
            has_entry_id: true,
            source: "codebuddy_cli".into(),
            provider_label: "session_log".into(),
            session_id: Some(conv_id.to_owned()),
            model_id,
            raw_model_id: raw_model,
            pricing_model,
            reasoning_effort: None,
            status: "completed".into(),
            created_at_ms,
            ttfb_ms: None,
            duration_ms: None,
            input_token_semantics: 1,
            fresh_input_tokens: fresh_input,
            cache_read_tokens: cache_read,
            cache_write_tokens: cache_write,
            cache_write_1h_tokens: 0,
            output_tokens,
            reasoning_tokens: 0,
            total_tokens,
            service_tier: None,
            pricing_tier: None,
            shadowed_by_call_id: None,
            source_file: path_str.to_owned(),
        });
    }
    rows
}

async fn sync_cli_root(
    store: &Store,
    root: &Path,
    hash_map: &BTreeMap<String, String>,
    pricing_refs: &[&str],
    stats: &mut SourceSyncStats,
) -> Result<()> {
    let files = collect_ext(root, "jsonl", 5);
    let cursors = store
        .external_sync_cursors_for_source("codebuddy_cli")
        .await?;
    for path in files {
        let path_str = path.to_string_lossy().to_string();
        let prev = cursors.get(&path_str);
        let Ok(Some(inc)) = read_jsonl_incremental(&path, prev) else {
            continue;
        };
        let mut rows = Vec::new();
        for (idx, line) in inc.lines.iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let Some(pd) = value.get("providerData") else {
                continue;
            };
            let Some((fresh_input, output_tokens, cache_read, cache_write, reasoning)) =
                cli_token_counts(pd)
            else {
                continue;
            };
            if fresh_input == 0 && output_tokens == 0 && cache_read == 0 && cache_write == 0 {
                continue;
            }
            let raw_model = pd
                .get("requestModelId")
                .or_else(|| pd.get("model"))
                .or_else(|| value.get("model"))
                .and_then(Value::as_str)
                .map(strip_custom_prefix)
                .filter(|m| !m.is_empty())
                .unwrap_or("unknown");
            let model_id = resolve_model_name(raw_model, hash_map);
            let pricing_model = match_pricing_key(&model_id, pricing_refs.iter().copied());
            let created_at_ms = value
                .get("timestamp")
                .and_then(parse_timestamp_ms)
                .unwrap_or(inc.modified_ms);
            let session_id = value
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let native_id = pd
                .get("stepSeq")
                .and_then(Value::as_i64)
                .map(|s| format!("step-{s}"))
                .or_else(|| value.get("id").and_then(Value::as_str).map(str::to_owned))
                .unwrap_or_else(|| format!("line-{}", inc.start_line_offset + idx as i64));
            let total_tokens = fresh_input
                .saturating_add(cache_read)
                .saturating_add(cache_write)
                .saturating_add(output_tokens);
            let entry_id = format!("codebuddy_cli:{session_id}:{native_id}");
            rows.push(NewExternalUsageRow {
                entry_id,
                semantic_id: format!(
                    "codebuddy_cli:{session_id}:{model_id}:{fresh_input}:{output_tokens}:{cache_read}:{}",
                    created_at_ms / 1000
                ),
                has_entry_id: true,
                source: "codebuddy_cli".into(),
                provider_label: "session_log".into(),
                session_id: Some(session_id.to_owned()),
                model_id,
                raw_model_id: raw_model.to_owned(),
                pricing_model,
                reasoning_effort: None,
                status: "completed".into(),
                created_at_ms,
                ttfb_ms: None,
                duration_ms: None,
                input_token_semantics: 1,
                fresh_input_tokens: fresh_input,
                cache_read_tokens: cache_read,
                cache_write_tokens: cache_write,
                cache_write_1h_tokens: 0,
                output_tokens,
                reasoning_tokens: reasoning,
                total_tokens,
                service_tier: None,
                pricing_tier: None,
                shadowed_by_call_id: None,
                source_file: path_str.clone(),
            });
        }
        let cursor = ExternalSyncCursor {
            file_path: path_str.clone(),
            source: "codebuddy_cli".into(),
            last_modified_ms: inc.modified_ms,
            last_file_size: inc.file_size,
            last_line_offset: inc.end_line_offset,
            last_byte_offset: Some(inc.end_byte_offset),
            last_tail_fingerprint: Some(inc.end_tail_fingerprint),
            parser_state_json: None,
            last_synced_at_ms: now_ms(),
        };
        let written = store
            .commit_external_usage_batch(&path_str, inc.full_reload, &rows, &cursor)
            .await?;
        stats.add(written);
    }
    Ok(())
}

fn cli_token_counts(provider_data: &Value) -> Option<(i64, i64, i64, i64, i64)> {
    let num = |v: &Value, ptr: &str| v.pointer(ptr).and_then(Value::as_i64).unwrap_or(0).max(0);
    if let Some(raw) = provider_data.get("rawUsage").filter(|v| v.is_object()) {
        let prompt = num(raw, "/prompt_tokens");
        let cache_read = [
            "/prompt_cache_hit_tokens",
            "/cache_read_input_tokens",
            "/cached_tokens",
            "/prompt_tokens_details/cached_tokens",
        ]
        .iter()
        .map(|ptr| num(raw, ptr))
        .max()
        .unwrap_or(0);
        let cache_write =
            num(raw, "/prompt_cache_write_tokens").max(num(raw, "/cache_creation_input_tokens"));
        let reasoning = num(raw, "/completion_thinking_tokens")
            .max(num(raw, "/completion_tokens_details/reasoning_tokens"));
        let fresh = normalize_fresh_input(1, prompt, cache_read, cache_write);
        return Some((
            fresh,
            num(raw, "/completion_tokens"),
            cache_read,
            cache_write,
            reasoning,
        ));
    }
    let usage = provider_data.get("usage").filter(|v| v.is_object())?;
    let prompt = num(usage, "/inputTokens");
    let cache_read = usage
        .get("inputTokensDetails")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|detail| num(detail, "/cached_tokens"))
        .sum::<i64>();
    let reasoning = usage
        .get("outputTokensDetails")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|detail| num(detail, "/reasoning_tokens"))
        .sum::<i64>();
    let fresh = normalize_fresh_input(1, prompt, cache_read, 0);
    Some((fresh, num(usage, "/outputTokens"), cache_read, 0, reasoning))
}

const MAX_CODEBUDDY_JSON_BYTES: u64 = 16 * 1024 * 1024;

fn read_regular_json_capped(path: &Path) -> Option<Value> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_CODEBUDDY_JSON_BYTES {
        return None;
    }
    let file = fs::File::open(path).ok()?;
    let mut raw = Vec::new();
    use std::io::Read;
    file.take(MAX_CODEBUDDY_JSON_BYTES + 1)
        .read_to_end(&mut raw)
        .ok()?;
    if raw.len() as u64 > MAX_CODEBUDDY_JSON_BYTES {
        return None;
    }
    serde_json::from_slice(&raw).ok()
}

fn strip_custom_prefix(raw: &str) -> &str {
    raw.strip_prefix("custom-local:").unwrap_or(raw)
}

fn is_safe_message_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains("..")
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn message_model(conversation_dir: &Path, request: &Value) -> Option<String> {
    let messages_dir = conversation_dir.join("messages");
    request
        .get("messages")
        .and_then(Value::as_array)?
        .iter()
        .rev()
        .filter_map(Value::as_str)
        .take(MODEL_LOOKUP_MESSAGES)
        .filter(|id| is_safe_message_id(id))
        .find_map(|id| {
            let candidate = messages_dir.join(format!("{id}.json"));
            if candidate.parent() != Some(messages_dir.as_path()) {
                return None;
            }
            let message = read_regular_json_capped(&candidate)?;
            let model = message.pointer("/extra/modelId")?.as_str()?.trim();
            let cleaned = strip_custom_prefix(model);
            (!cleaned.is_empty()).then(|| cleaned.to_owned())
        })
}

fn selected_model(workspace_index: &Value, conv_id: &str, kind: &str) -> Option<String> {
    let conv = workspace_index
        .get("conversations")
        .and_then(Value::as_array)?
        .iter()
        .find(|c| c.get("id").and_then(Value::as_str) == Some(conv_id))?;
    let raw = conv
        .get("selectedModelId")
        .and_then(Value::as_str)
        .or_else(|| {
            if kind.is_empty() {
                None
            } else {
                conv.pointer(&format!("/modelMap/{kind}"))
                    .and_then(Value::as_str)
            }
        })?;
    let cleaned = strip_custom_prefix(raw.trim());
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

fn subdirs(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_codebuddy_ide_complete_request_with_workspace_model_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let index = serde_json::json!({
            "requests": [
                {
                    "id": "unfinished",
                    "type": "craft",
                    "state": "streaming",
                    "startedAt": 1_788_079_072_718i64,
                    "usage": { "inputTokens": 100, "outputTokens": 20 }
                },
                {
                    "id": "req-1",
                    "type": "craft",
                    "state": "complete",
                    "startedAt": 1_788_079_072_718i64,
                    "messages": ["m1"],
                    "usage": {
                        "inputTokens": 203_567,
                        "outputTokens": 5_834,
                        "cacheTokens": 152_000,
                        "cachedWriteTokens": 0
                    }
                }
            ]
        });
        let workspace = serde_json::json!({
            "conversations": [{
                "id": "conv-1",
                "selectedModelId": "custom-local:hy3-x"
            }]
        });
        let rows = parse_ide_requests(
            &index,
            dir.path(),
            "conv-1",
            &workspace,
            "index.json",
            0,
            &BTreeMap::new(),
            &[],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model_id, "hy3-x");
        assert_eq!(rows[0].fresh_input_tokens, 51_567);
        assert_eq!(rows[0].cache_read_tokens, 152_000);
        assert_eq!(rows[0].output_tokens, 5_834);
        assert_eq!(rows[0].total_tokens, 209_401);
    }

    #[test]
    fn parses_codebuddy_cli_raw_usage_fresh_input() {
        let pd = serde_json::json!({
            "rawUsage": {
                "prompt_tokens": 1_000,
                "prompt_cache_hit_tokens": 600,
                "prompt_cache_write_tokens": 100,
                "completion_tokens": 200,
                "completion_thinking_tokens": 50
            }
        });
        assert_eq!(cli_token_counts(&pd), Some((300, 200, 600, 100, 50)));
    }

    #[test]
    fn rejects_path_traversal_message_ids() {
        assert!(is_safe_message_id("msg_123-abc.1"));
        assert!(!is_safe_message_id(""));
        assert!(!is_safe_message_id("."));
        assert!(!is_safe_message_id(".."));
        assert!(!is_safe_message_id("../secret"));
        assert!(!is_safe_message_id("..\\secret"));
        assert!(!is_safe_message_id("sub/msg"));
        assert!(!is_safe_message_id("C:\\Windows\\win"));
    }
}
