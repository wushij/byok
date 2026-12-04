//! Claude Code（CLI 与 VS Code 插件）的用户设置（`~/.claude/settings.json`）。
//!
//! 接管分两部分：
//! - `env`：把 `ANTHROPIC_BASE_URL` / `ANTHROPIC_AUTH_TOKEN` 与各档模型变量指到本机
//!   网关，Claude Code 才会把请求发进来；
//! - `modelSettings.<model>.autoCompactWindow`：Desktop 的 profile 只能声明 1M 变体，
//!   这里把每个模型的自动压缩窗口改回它的真实上下文。
//!
//! 两者都记原值，撤销时逐键还原。

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{anthropic::models::discovery_id, Error, Result};

use super::desktop::DesktopModel;
use super::{
    atomic_write, backup_once, content_hash, parse_json, read_optional, remove_file_if_exists,
    CodeTakeoverState,
};

const RECEIPT_FILE: &str = "claude-code-settings.json";
const RECEIPT_VERSION: u32 = 3;
const MIN_AUTO_COMPACT_WINDOW: u64 = 100_000;
const MAX_AUTO_COMPACT_WINDOW: u64 = 1_000_000;
const LONG_CONTEXT_THRESHOLD: u64 = 200_000;

/// 网关地址与令牌：写进 `env` 的两个必填键。
pub(crate) struct CodeGateway<'a> {
    pub base_url: &'a str,
    pub token: &'a str,
}

/// 四档模型变量：值写 `discovery_id`，名称写显示名。
const MODEL_ENV_KEYS: [(&str, &str); 4] = [
    (
        "ANTHROPIC_DEFAULT_OPUS_MODEL",
        "ANTHROPIC_DEFAULT_OPUS_MODEL_NAME",
    ),
    (
        "ANTHROPIC_DEFAULT_SONNET_MODEL",
        "ANTHROPIC_DEFAULT_SONNET_MODEL_NAME",
    ),
    (
        "ANTHROPIC_DEFAULT_HAIKU_MODEL",
        "ANTHROPIC_DEFAULT_HAIKU_MODEL_NAME",
    ),
    (
        "ANTHROPIC_DEFAULT_FABLE_MODEL",
        "ANTHROPIC_DEFAULT_FABLE_MODEL_NAME",
    ),
];

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Receipt {
    version: u32,
    path: String,
    created: bool,
    previous: BTreeMap<String, Option<Value>>,
    /// `env` 里被接管键的原值；旧收据没有这个字段时按空处理。
    #[serde(default)]
    previous_env: BTreeMap<String, Option<Value>>,
    /// `modelPicker` 的原值；`None` 表示原本没有这个键。版本 2 的旧收据没有它。
    #[serde(default)]
    previous_model_picker: Option<Value>,
    applied_hash: String,
}

pub(crate) fn apply(
    state_dir: &Path,
    models: &[DesktopModel],
    gateway: &CodeGateway<'_>,
) -> Result<()> {
    let path = settings_path()?;
    apply_at(state_dir, &path, models, gateway)
}

pub(crate) fn undo(state_dir: &Path) -> Result<()> {
    let path = settings_path()?;
    undo_at(state_dir, &path)
}

/// 状态与界面共用的设置文件路径。
pub(crate) fn settings_file_path() -> Result<PathBuf> {
    settings_path()
}

/// 读 `settings.json` 判断 Claude Code 是否已经指向当前网关。
pub(crate) fn inspect(gateway: &CodeGateway<'_>) -> Result<CodeTakeoverState> {
    let path = settings_path()?;
    let Some(raw) = read_optional(&path)? else {
        return Ok(CodeTakeoverState::Missing);
    };
    let document = parse_json(&raw)
        .map_err(|error| Error::Config(format!("cannot parse {}: {error}", path.display())))?;
    let Some(env) = document.get("env").and_then(Value::as_object) else {
        return Ok(CodeTakeoverState::Missing);
    };
    let base = env.get("ANTHROPIC_BASE_URL").and_then(Value::as_str);
    let token = env.get("ANTHROPIC_AUTH_TOKEN").and_then(Value::as_str);
    if base == Some(gateway.base_url) && token == Some(gateway.token) {
        Ok(CodeTakeoverState::Applied)
    } else if base.is_some() || token.is_some() {
        Ok(CodeTakeoverState::Stale)
    } else {
        Ok(CodeTakeoverState::Missing)
    }
}

fn settings_path() -> Result<PathBuf> {
    if let Some(directory) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        return Ok(PathBuf::from(directory).join("settings.json"));
    }
    let home = dirs::home_dir()
        .ok_or_else(|| Error::Config("cannot resolve the user home directory".into()))?;
    Ok(home.join(".claude").join("settings.json"))
}

fn receipt_path(state_dir: &Path) -> PathBuf {
    state_dir.join(RECEIPT_FILE)
}

fn auto_compact_window(model: &DesktopModel) -> Option<u64> {
    model
        .context_window_tokens
        .filter(|window| *window > LONG_CONTEXT_THRESHOLD)
        .map(|window| window.clamp(MIN_AUTO_COMPACT_WINDOW, MAX_AUTO_COMPACT_WINDOW))
}

fn model_id(model: &DesktopModel) -> String {
    discovery_id(&model.model_hash)
}

/// env 里写的模型 ID：长上下文模型带 `[1m]` 后缀。
///
/// Claude Code 对不认识的网关模型默认按 200K 处理，`autoCompactWindow` 也会被截到
/// 200K；`[1m]` 是官方开关，客户端在发给 provider 前会剥掉后缀，网关收到的仍是
/// `claude-<hash>`。
fn env_model_id(model: &DesktopModel) -> String {
    let id = model_id(model);
    if model
        .context_window_tokens
        .is_some_and(|window| window > LONG_CONTEXT_THRESHOLD)
    {
        format!("{id}[1m]")
    } else {
        id
    }
}

/// 写进 `env` 的键值：网关地址、令牌、默认模型，以及四档模型的 ID 与显示名。
///
/// 模型不足四档时重复第一项，保证每个变量都指向一个真实可路由的模型；顺序即用户
/// 在接入配置里排的顺序（第一项是默认）。
fn gateway_env_entries(
    gateway: &CodeGateway<'_>,
    models: &[DesktopModel],
) -> Vec<(String, String)> {
    let ids: Vec<(String, String)> = models
        .iter()
        .map(|model| {
            let id = env_model_id(model);
            let label = model
                .label
                .clone()
                .filter(|label| !label.trim().is_empty())
                .unwrap_or_else(|| model_id(model));
            (id, label)
        })
        .collect();
    let default = ids.first().cloned();
    let mut entries = vec![
        ("ANTHROPIC_BASE_URL".to_owned(), gateway.base_url.to_owned()),
        ("ANTHROPIC_AUTH_TOKEN".to_owned(), gateway.token.to_owned()),
    ];
    if let Some((id, _)) = &default {
        entries.push(("ANTHROPIC_MODEL".to_owned(), id.clone()));
        // 子代理走单独的变量；不接管的话它会继续用旧平台的模型名。
        entries.push(("CLAUDE_CODE_SUBAGENT_MODEL".to_owned(), id.clone()));
    }
    for (index, (model_key, name_key)) in MODEL_ENV_KEYS.iter().enumerate() {
        // 模型不足四档时不写多余档位：回落第一项会让 Opus 与 Fable 显示成同一个模型。
        let Some((id, label)) = ids.get(index) else {
            continue;
        };
        entries.push(((*model_key).to_owned(), id.clone()));
        entries.push(((*name_key).to_owned(), label.clone()));
    }
    entries
}

/// `/model` 选择器：只列本应用接管的模型，隐藏内置阵容、网关发现条目和原始 ID 行。
///
/// 不写这个键时，Claude Code 会把内置 Fable、`/v1/models` 发现的 `claude-<hash>[1m]`
/// 以及 `ANTHROPIC_MODEL` 的原始 ID 一起列出来，菜单项数会多于实际接管的模型数，
/// 而且原始 ID 对用户不可读。
fn model_picker(models: &[DesktopModel]) -> Value {
    let options = models
        .iter()
        .map(|model| {
            let label = model
                .label
                .as_deref()
                .map(str::trim)
                .filter(|label| !label.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| model_id(model));
            // 不写描述时 Claude Code 会回落成「Custom model (<discovery id>)」，
            // 把内部 ID 暴露给用户；写死描述又会盖掉 1M 标记，所以按真实窗口生成。
            let description = if model
                .context_window_tokens
                .is_some_and(|window| window > LONG_CONTEXT_THRESHOLD)
            {
                "Local gateway · 1M context"
            } else {
                "Local gateway"
            };
            serde_json::json!({
                "model": env_model_id(model),
                "label": label,
                "description": description,
                "behavesAs": model
                    .tier
                    .map_or(super::DEFAULT_BEHAVES_AS, super::Family::behaves_as),
            })
        })
        .collect::<Vec<_>>();
    serde_json::json!({
        "replaceBuiltInOptions": true,
        "options": options,
    })
}

fn apply_at(
    state_dir: &Path,
    path: &Path,
    models: &[DesktopModel],
    gateway: &CodeGateway<'_>,
) -> Result<()> {
    if models.is_empty() {
        return Err(Error::Config(
            "select at least one model for Claude Code".into(),
        ));
    }
    let raw = read_optional(path)?;
    let created = raw.is_none();
    let mut document = match raw.as_deref() {
        Some(text) => parse_json(text)
            .map_err(|error| Error::Config(format!("cannot parse {}: {error}", path.display())))?,
        None => Value::Object(Map::new()),
    };
    validate_document(&document, path)?;

    let previous_receipt = read_receipt(state_dir)?;
    let mut previous = previous_receipt
        .as_ref()
        .filter(|receipt| same_text_path(&receipt.path, path))
        .map(|receipt| receipt.previous.clone())
        .unwrap_or_default();

    let desired: BTreeSet<_> = models
        .iter()
        .filter(|model| auto_compact_window(model).is_some())
        .map(model_id)
        .collect();

    // A short-context-only selection is not a reason to create or rewrite the
    // user's Claude Code settings. If an earlier takeover is being replaced,
    // fall through so its old entries can be restored.
    if desired.is_empty() && previous_receipt.is_none() {
        return Ok(());
    }

    let model_settings = document
        .as_object_mut()
        .expect("validated as an object")
        .entry("modelSettings".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let model_settings = model_settings.as_object_mut().ok_or_else(|| {
        Error::Config(format!(
            "{}: modelSettings must be a JSON object",
            path.display()
        ))
    })?;

    // 先把不再接管的模型恢复原值，避免旧的 1M 压缩设置继续生效。
    for old_id in previous.keys().filter(|id| !desired.contains(*id)) {
        restore_entry(
            model_settings,
            old_id,
            previous.get(old_id).cloned().flatten(),
        );
    }
    previous.retain(|id, _| desired.contains(id));

    for model in models {
        let Some(window) = auto_compact_window(model) else {
            continue;
        };
        let id = model_id(model);
        if !previous.contains_key(&id) {
            let original = model_settings.get(&id).cloned();
            previous.insert(id.clone(), original);
        }
        let entry = model_settings
            .entry(id.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        let entry = entry.as_object_mut().ok_or_else(|| {
            Error::Config(format!(
                "{}: modelSettings.{id} must be a JSON object",
                path.display()
            ))
        })?;
        entry.insert("autoCompactWindow".to_owned(), Value::Number(window.into()));
    }

    if model_settings.is_empty() {
        document
            .as_object_mut()
            .expect("validated as an object")
            .remove("modelSettings");
    }

    // 网关地址与模型变量：Claude Code 靠这些键才会把请求发到本机网关。
    let mut previous_env = previous_receipt
        .as_ref()
        .filter(|receipt| same_text_path(&receipt.path, path))
        .map(|receipt| receipt.previous_env.clone())
        .unwrap_or_default();
    let env_object = document
        .as_object_mut()
        .expect("validated as an object")
        .entry("env".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let env_object = env_object
        .as_object_mut()
        .ok_or_else(|| Error::Config(format!("{}: env must be a JSON object", path.display())))?;
    let entries = gateway_env_entries(gateway, models);
    let written: BTreeSet<String> = entries.iter().map(|(key, _)| key.clone()).collect();
    // 不再接管的档位：有原值就还原，没有就删掉，避免留下旧平台的模型名或重复条目。
    let stale_keys: Vec<String> = MODEL_ENV_KEYS
        .iter()
        .flat_map(|(model_key, name_key)| [(*model_key).to_owned(), (*name_key).to_owned()])
        .filter(|key| !written.contains(key))
        .collect();
    for key in stale_keys {
        match previous_env.remove(&key) {
            Some(original) => restore_entry(env_object, &key, original),
            None => {
                env_object.remove(&key);
            }
        }
    }
    for (key, value) in entries {
        if !previous_env.contains_key(&key) {
            previous_env.insert(key.clone(), env_object.get(&key).cloned());
        }
        env_object.insert(key, Value::String(value));
    }
    if env_object.is_empty() {
        document
            .as_object_mut()
            .expect("validated as an object")
            .remove("env");
    }

    // 模型选择器：只列接管的模型。原值随收据保存，撤销时逐键还原。
    let previous_model_picker = match previous_receipt
        .as_ref()
        .filter(|receipt| same_text_path(&receipt.path, path))
    {
        Some(receipt) if receipt.version >= RECEIPT_VERSION => {
            receipt.previous_model_picker.clone()
        }
        _ => document.get("modelPicker").cloned(),
    };
    document
        .as_object_mut()
        .expect("validated as an object")
        .insert("modelPicker".to_owned(), model_picker(models));

    let text = pretty(&document)?;
    if raw.as_deref() != Some(text.as_str()) {
        backup_once(path)?;
        atomic_write(path, text.as_bytes())?;
    }

    let receipt = Receipt {
        version: RECEIPT_VERSION,
        path: path.display().to_string(),
        created,
        previous,
        previous_env,
        previous_model_picker,
        applied_hash: content_hash(&text),
    };
    write_receipt(state_dir, &receipt)
}

fn undo_at(state_dir: &Path, path: &Path) -> Result<()> {
    let Some(receipt) = read_receipt(state_dir)? else {
        return Ok(());
    };
    if !same_text_path(&receipt.path, path) {
        return Err(Error::Config(format!(
            "the Claude Code settings receipt belongs to {}; undo will not touch {}",
            receipt.path,
            path.display()
        )));
    }
    let Some(raw) = read_optional(path)? else {
        remove_file_if_exists(&receipt_path(state_dir))?;
        return Ok(());
    };
    let mut document = parse_json(&raw)
        .map_err(|error| Error::Config(format!("cannot parse {}: {error}", path.display())))?;
    validate_document(&document, path)?;
    let model_settings = document
        .as_object_mut()
        .expect("validated as an object")
        .entry("modelSettings".to_owned())
        .or_insert_with(|| Value::Object(Map::new()));
    let model_settings = model_settings.as_object_mut().ok_or_else(|| {
        Error::Config(format!(
            "{}: modelSettings must be a JSON object",
            path.display()
        ))
    })?;
    for (id, previous) in receipt.previous {
        restore_entry(model_settings, &id, previous);
    }
    if model_settings.is_empty() {
        document
            .as_object_mut()
            .expect("validated as an object")
            .remove("modelSettings");
    }
    // 还原 `env` 里被接管的键：有原值的写回，原本不存在的删掉。
    let mut env_empty = false;
    if !receipt.previous_env.is_empty() {
        if let Some(env_object) = document
            .as_object_mut()
            .expect("validated as an object")
            .get_mut("env")
            .and_then(Value::as_object_mut)
        {
            for (key, previous) in receipt.previous_env {
                restore_entry(env_object, &key, previous);
            }
            env_empty = env_object.is_empty();
        }
        if env_empty {
            document
                .as_object_mut()
                .expect("validated as an object")
                .remove("env");
        }
    }
    // 版本 2 的旧收据没接管 modelPicker，撤销时不要碰用户原有的这个键。
    if receipt.version >= 3 {
        match receipt.previous_model_picker {
            Some(value) => {
                document
                    .as_object_mut()
                    .expect("validated as an object")
                    .insert("modelPicker".to_owned(), value);
            }
            None => {
                document
                    .as_object_mut()
                    .expect("validated as an object")
                    .remove("modelPicker");
            }
        }
    }
    let text = pretty(&document)?;
    if receipt.created && document.as_object().is_some_and(Map::is_empty) {
        remove_file_if_exists(path)?;
    } else if raw != text {
        backup_once(path)?;
        atomic_write(path, text.as_bytes())?;
    }
    remove_file_if_exists(&receipt_path(state_dir))
}

fn restore_entry(model_settings: &mut Map<String, Value>, id: &str, previous: Option<Value>) {
    match previous {
        Some(value) => {
            model_settings.insert(id.to_owned(), value);
        }
        None => {
            model_settings.remove(id);
        }
    }
}

fn validate_document(document: &Value, path: &Path) -> Result<()> {
    if !document.is_object() {
        return Err(Error::Config(format!(
            "{} must contain a JSON object",
            path.display()
        )));
    }
    Ok(())
}

fn read_receipt(state_dir: &Path) -> Result<Option<Receipt>> {
    let Some(text) = read_optional(&receipt_path(state_dir))? else {
        return Ok(None);
    };
    let receipt = serde_json::from_str(&text)
        .map_err(|error| Error::Config(format!("invalid Claude Code settings receipt: {error}")))?;
    Ok(Some(receipt))
}

fn write_receipt(state_dir: &Path, receipt: &Receipt) -> Result<()> {
    let text = pretty(&serde_json::to_value(receipt)?)?;
    atomic_write(&receipt_path(state_dir), text.as_bytes())
}

fn pretty(document: &Value) -> Result<String> {
    Ok(format!("{}\n", serde_json::to_string_pretty(document)?))
}

fn same_text_path(left: &str, right: &Path) -> bool {
    let left = Path::new(left);
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_client::Family;

    fn model(hash: &str, window: Option<u64>) -> DesktopModel {
        DesktopModel {
            model_hash: hash.into(),
            label: Some(hash.into()),
            tier: Some(Family::Sonnet),
            context_window_tokens: window,
        }
    }

    fn gateway() -> CodeGateway<'static> {
        CodeGateway {
            base_url: "http://127.0.0.1:43121",
            token: "gateway-token",
        }
    }

    fn write(path: &Path, value: Value) {
        std::fs::write(path, pretty(&value).unwrap()).unwrap();
    }

    #[test]
    fn long_context_models_get_a_real_auto_compact_window_and_other_keys_survive() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");
        write(
            &path,
            serde_json::json!({
                "outputStyle": "Proactive",
                "modelSettings": {
                    "claude-other": { "effortLevel": "high" }
                }
            }),
        );

        apply_at(&state, &path, &[model("hash", Some(600_000))], &gateway()).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["outputStyle"], "Proactive");
        assert_eq!(
            document["modelSettings"]["claude-other"]["effortLevel"],
            "high"
        );
        assert_eq!(
            document["modelSettings"]["claude-hash"]["autoCompactWindow"],
            600_000
        );

        undo_at(&state, &path).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            document["modelSettings"]["claude-other"]["effortLevel"],
            "high"
        );
        assert!(document["modelSettings"].get("claude-hash").is_none());
        assert_eq!(document["outputStyle"], "Proactive");
    }

    #[test]
    fn short_context_models_do_not_create_a_claude_settings_file() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");

        apply_at(&state, &path, &[model("short", Some(128_000))], &gateway()).unwrap();
        assert!(!path.exists());
        undo_at(&state, &path).unwrap();
    }

    #[test]
    fn reapply_replaces_old_window_and_undo_restores_original_value() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");
        write(
            &path,
            serde_json::json!({
                "modelSettings": {
                    "claude-hash": { "autoCompactWindow": 300_000, "effortLevel": "high" }
                }
            }),
        );

        apply_at(&state, &path, &[model("hash", Some(600_000))], &gateway()).unwrap();
        apply_at(&state, &path, &[model("hash", Some(500_000))], &gateway()).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            document["modelSettings"]["claude-hash"]["autoCompactWindow"],
            500_000
        );
        undo_at(&state, &path).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            document["modelSettings"]["claude-hash"]["autoCompactWindow"],
            300_000
        );
        assert_eq!(
            document["modelSettings"]["claude-hash"]["effortLevel"],
            "high"
        );
    }

    #[test]
    fn apply_writes_a_model_picker_with_only_the_taken_over_models() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");

        let mut second = model("second", Some(128_000));
        second.label = Some("DeepSeek V4".into());
        second.tier = None;
        apply_at(
            &state,
            &path,
            &[model("first", Some(600_000)), second],
            &gateway(),
        )
        .unwrap();

        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let picker = &document["modelPicker"];
        assert_eq!(picker["replaceBuiltInOptions"], true);
        let options = picker["options"].as_array().unwrap();
        assert_eq!(options.len(), 2, "only the taken-over models are listed");
        assert_eq!(options[0]["model"], "claude-first[1m]");
        assert_eq!(options[0]["label"], "first");
        assert_eq!(options[0]["description"], "Local gateway · 1M context");
        assert_eq!(options[0]["behavesAs"], "claude-sonnet-5");
        assert_eq!(options[1]["model"], "claude-second");
        assert_eq!(options[1]["label"], "DeepSeek V4");
        assert_eq!(options[1]["description"], "Local gateway");
        assert_eq!(options[1]["behavesAs"], "claude-opus-4-8");

        undo_at(&state, &path).unwrap();
        assert!(
            !path.exists(),
            "undo removes the settings file this application created"
        );
    }

    #[test]
    fn undo_restores_the_previous_model_picker() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");
        let original = serde_json::json!({
            "options": [{ "model": "claude-opus-5", "label": "Opus" }]
        });
        write(
            &path,
            serde_json::json!({ "modelPicker": original.clone() }),
        );

        apply_at(&state, &path, &[model("hash", Some(600_000))], &gateway()).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["modelPicker"]["replaceBuiltInOptions"], true);

        undo_at(&state, &path).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document["modelPicker"], original);
    }

    #[test]
    fn an_old_receipt_leaves_model_picker_alone() {
        let directory = tempfile::tempdir().unwrap();
        let state = directory.path().join("state");
        std::fs::create_dir_all(&state).unwrap();
        let path = directory.path().join("settings.json");
        let picker = serde_json::json!({ "options": [] });
        write(
            &path,
            serde_json::json!({
                "env": { "ANTHROPIC_BASE_URL": "http://127.0.0.1:43121" },
                "modelPicker": picker.clone()
            }),
        );
        let receipt = serde_json::json!({
            "version": 2,
            "path": path.display().to_string(),
            "created": false,
            "previous": {},
            "previous_env": { "ANTHROPIC_BASE_URL": null },
            "applied_hash": "old"
        });
        std::fs::write(state.join(RECEIPT_FILE), pretty(&receipt).unwrap()).unwrap();

        undo_at(&state, &path).unwrap();
        let document: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            document["modelPicker"], picker,
            "a version 2 receipt never touched the picker"
        );
    }
}
