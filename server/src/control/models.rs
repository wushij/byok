//! Implements model configuration endpoints.
use axum::{
    extract::{Path, State},
    http::StatusCode,
    Json,
};
use serde::{Deserialize, Serialize};

use crate::{
    model::{ModelConfig, ModelConfigInput},
    Result,
};

use super::{ControlService, DiscoveredModels, ModelConnectivityResult, ModelDiscoveryInput};

/// 模型配置的对外表示：明细与内部表示一致，凭据只以"是否已配置"出现。
///
/// `ModelConfig` 的 `api_key` 不参与序列化，所以这里不会带出明文；需要凭据本身的动作
/// （连通性测试、获取模型列表、复制模型）都由服务端读回数据库完成。
///
/// 例外是用户在常规设置里显式开启「显示已保存的 API Key」：此时列表额外带出
/// `api_key` 明文，编辑表单才能预填。开关关闭时字段完全缺席。
#[derive(Serialize)]
pub struct ModelView {
    #[serde(flatten)]
    model: ModelConfig,
    api_key_configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
}

impl From<ModelConfig> for ModelView {
    fn from(model: ModelConfig) -> Self {
        Self {
            api_key_configured: !model.api_key.trim().is_empty(),
            model,
            api_key: None,
        }
    }
}

/// `reveal` 为真表示用户已开启密钥显示：把明文一并带出，否则保持脱敏形状。
fn view(model: ModelConfig, reveal: bool) -> ModelView {
    let api_key = reveal.then(|| model.api_key.clone());
    ModelView {
        api_key_configured: !model.api_key.trim().is_empty(),
        model,
        api_key,
    }
}

fn views(models: Vec<ModelConfig>, reveal: bool) -> Vec<ModelView> {
    models
        .into_iter()
        .map(|model| view(model, reveal))
        .collect()
}

#[derive(Deserialize)]
pub struct SaveModels {
    pub models: Vec<ModelSave>,
}

/// 保存一个模型时的请求体：配置本身，外加不在 `model_configs` 表里的能力开关。
///
/// 能力缺席（老前端、脚本）表示"不改"：新建按缺省值（支持图片），编辑保持原值。
#[derive(Deserialize)]
pub struct ModelSave {
    #[serde(flatten)]
    pub input: ModelConfigInput,
    #[serde(default)]
    pub supports_images: Option<bool>,
}

#[derive(Deserialize)]
pub struct ModelOrder {
    pub model_hashes: Vec<String>,
}

#[derive(Deserialize)]
pub struct DuplicateModel {
    pub display_name: String,
}

async fn reveal_api_keys(service: &ControlService) -> Result<bool> {
    Ok(service.desktop_settings().await?.reveal_api_keys)
}

pub async fn list(State(service): State<ControlService>) -> Result<Json<Vec<ModelView>>> {
    let reveal = reveal_api_keys(&service).await?;
    Ok(Json(views(service.models().await?, reveal)))
}

pub async fn create(
    State(service): State<ControlService>,
    Json(input): Json<SaveModels>,
) -> Result<(StatusCode, Json<Vec<ModelView>>)> {
    let (inputs, flags): (Vec<_>, Vec<_>) = input
        .models
        .into_iter()
        .map(|entry| (entry.input, entry.supports_images))
        .unzip();
    let mut models = service.create_models(&inputs).await?;
    for (model, flag) in models.iter_mut().zip(flags) {
        service.set_model_supports_images(model, flag).await?;
    }
    let reveal = reveal_api_keys(&service).await?;
    Ok((StatusCode::CREATED, Json(views(models, reveal))))
}

pub async fn duplicate(
    State(service): State<ControlService>,
    Path(model_hash): Path<String>,
    Json(input): Json<DuplicateModel>,
) -> Result<(StatusCode, Json<ModelView>)> {
    let duplicated = service
        .duplicate_model(&model_hash, &input.display_name)
        .await?;
    let reveal = reveal_api_keys(&service).await?;
    Ok((StatusCode::CREATED, Json(view(duplicated, reveal))))
}

pub async fn reorder(
    State(service): State<ControlService>,
    Json(input): Json<ModelOrder>,
) -> Result<Json<Vec<ModelView>>> {
    let models = service.reorder_models(&input.model_hashes).await?;
    let reveal = reveal_api_keys(&service).await?;
    Ok(Json(views(models, reveal)))
}

pub async fn remove(
    State(service): State<ControlService>,
    Path(model_hash): Path<String>,
) -> Result<StatusCode> {
    service.delete_model(&model_hash).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update(
    State(service): State<ControlService>,
    Path(model_hash): Path<String>,
    Json(input): Json<ModelSave>,
) -> Result<Json<ModelView>> {
    let mut model = service.update_model(&model_hash, &input.input).await?;
    service
        .set_model_supports_images(&mut model, input.supports_images)
        .await?;
    let reveal = reveal_api_keys(&service).await?;
    Ok(Json(view(model, reveal)))
}

pub async fn test(
    State(service): State<ControlService>,
    Path((model_hash, test_id)): Path<(String, String)>,
) -> Result<Json<ModelConnectivityResult>> {
    Ok(Json(service.test_model(&model_hash, &test_id).await?))
}

pub async fn cancel(
    State(service): State<ControlService>,
    Path((_model_hash, test_id)): Path<(String, String)>,
) -> Result<StatusCode> {
    service.cancel_model_test(&test_id);
    Ok(StatusCode::NO_CONTENT)
}

pub async fn discover(
    State(service): State<ControlService>,
    Json(input): Json<ModelDiscoveryInput>,
) -> Result<Json<DiscoveredModels>> {
    Ok(Json(service.discover_models(&input).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ModelType, OPENAI_CHAT_ENDPOINT};

    fn model() -> ModelConfig {
        ModelConfig {
            model_hash: "01234567".into(),
            sort_order: 1,
            display_name: "Test Model".into(),
            group_name: None,
            model_type: ModelType::OpenAi,
            model_family: Default::default(),
            base_url: "https://example.com/v1/chat/completions".into(),
            use_full_url: true,
            api_key: "sk-secret".into(),
            tooltip_data: "Test Model".into(),
            model_id: "test-model".into(),
            reasoning_effort: None,
            openai_endpoint: OPENAI_CHAT_ENDPOINT.into(),
            openai_extra_params_enabled: false,
            openai_extra_params: serde_json::json!({}),
            custom_headers_enabled: false,
            custom_headers: serde_json::json!({}),
            anthropic_extra_params_enabled: false,
            anthropic_extra_params: serde_json::json!({}),
            context_window_tokens: None,
            max_completion_tokens: None,
            anthropic_max_tokens: None,
            anthropic_thinking_effort: None,
            thinking_budget_tokens: None,
            supports_images: true,
            created_at_ms: 1,
            updated_at_ms: 1,
        }
    }

    /// 列表/详情只回"是否已配置"：明文凭据不能出现在响应里。
    #[test]
    fn model_view_reports_only_whether_a_credential_is_configured() {
        let view = serde_json::to_value(ModelView::from(model())).unwrap();
        assert_eq!(view["api_key_configured"], serde_json::json!(true));
        assert!(view.get("api_key").is_none());
        assert!(!view.to_string().contains("sk-secret"));
        // 其余字段原样带出，前端表单不需要第二份形状。
        assert_eq!(view["model_id"], serde_json::json!("test-model"));
        assert_eq!(view["type"], serde_json::json!("openai"));
    }

    /// 用户在常规设置里开启「显示已保存的 API Key」后，列表才带出明文。
    #[test]
    fn model_view_reveals_the_credential_only_when_enabled() {
        let hidden = serde_json::to_value(view(model(), false)).unwrap();
        assert!(hidden.get("api_key").is_none());
        assert!(!hidden.to_string().contains("sk-secret"));

        let revealed = serde_json::to_value(view(model(), true)).unwrap();
        assert_eq!(revealed["api_key"], serde_json::json!("sk-secret"));
        assert_eq!(revealed["api_key_configured"], serde_json::json!(true));
    }

    /// 空凭据只可能来自"没配过"的历史行：照样只回布尔值，不能回空串。
    #[test]
    fn model_view_reports_a_missing_credential_as_false() {
        let view = serde_json::to_value(ModelView::from(ModelConfig {
            api_key: "  ".into(),
            ..model()
        }))
        .unwrap();
        assert_eq!(view["api_key_configured"], serde_json::json!(false));
    }
}
