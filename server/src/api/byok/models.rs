use std::collections::HashSet;

use serde_json::{json, Value};

use crate::{plugin::PluginRegistry, store::Store, Result};

#[derive(Clone)]
pub(super) struct ListedModel {
    pub public_id: String,
    pub internal_id: String,
    pub display_name: String,
}

pub(super) async fn list(store: &Store, plugins: &PluginRegistry) -> Result<Vec<ListedModel>> {
    let mut models = Vec::new();
    let mut ids = HashSet::new();
    let mut configured = store.models().await?;
    configured.sort_by(|left, right| {
        left.sort_order
            .cmp(&right.sort_order)
            .then_with(|| left.display_name.cmp(&right.display_name))
            .then_with(|| left.model_hash.cmp(&right.model_hash))
    });
    for model in configured {
        /* 对外只用模型真名：模型库里存的完整标识可能带供应商前缀，这里统一去掉。
        项目模型库本身不改，只影响 /byok/v1 对外暴露的名字。 */
        let base_id = model
            .model_id
            .rsplit('/')
            .next()
            .unwrap_or(&model.model_id)
            .to_owned();
        /* 同名模型依次编号 gpt-5、gpt-5-2、gpt-5-3：后缀只用来区分「第几条同配置的
        模型」，不暴露内部哈希。循环兜住「按序号拼出来的名字已经被占用」的情况。 */
        let public_id = if ids.insert(base_id.clone()) {
            base_id
        } else {
            let mut suffix = 2;
            loop {
                let candidate = format!("{base_id}-{suffix}");
                if ids.insert(candidate.clone()) {
                    break candidate;
                }
                suffix += 1;
            }
        };
        models.push(ListedModel {
            public_id,
            internal_id: model.model_hash,
            display_name: model.display_name,
        });
    }
    for model in plugins.configured_models().await {
        let public_id = format!(
            "plugin:{}:{}/{}",
            model.plugin_id, model.provider_id, model.model_id
        );
        if ids.insert(public_id.clone()) {
            models.push(ListedModel {
                public_id,
                internal_id: model.id,
                display_name: model.display_name,
            });
        }
    }
    Ok(models)
}

pub(super) fn response(models: &[ListedModel]) -> Value {
    json!({"object":"list","data":models.iter().map(|model| json!({
        "id":model.public_id,"object":"model","created":0,"owned_by":"byok",
        "name":model.display_name
    })).collect::<Vec<_>>()})
}
