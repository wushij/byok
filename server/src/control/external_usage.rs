//! 外部 Agent 会话日志同步、清理、已观察模型与 `models.dev` 参考定价差异预览/导入接口。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    external_usage::{
        normalize::{is_free_model_id, match_pricing_key},
        ExternalUsageStatus, SyncRunReport,
    },
    store::{
        now_ms, CurrencyPricing, ExternalStorageStats, ExternalUsageSettings, ModelTokenPricing,
        PeakSchedule, PricingMode, TokenPrice, TokenPricingSettings,
    },
    Error, Result,
};

use super::ControlService;

const AUTO_PRICING_STARTUP_DELAY: Duration = Duration::from_secs(20);
const AUTO_PRICING_CHECK_INTERVAL: Duration = Duration::from_secs(3_600);
const AUTO_PRICING_MIN_INTERVAL_MS: i64 = 24 * 60 * 60 * 1_000;

#[derive(Clone, Debug, Serialize)]
pub struct ObservedExternalModel {
    pub model_id: String,
    pub source: String,
    pub calls: i64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ClearExternalInput {
    #[serde(default)]
    pub reset_cursors: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExternalPricingCandidate {
    pub model_id: String,
    pub display_name: String,
    pub vendor: String,
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_read_per_million: f64,
    pub cache_write_per_million: f64,
    pub status: &'static str, // "new" | "update"
    pub previous_input: Option<f64>,
    pub previous_output: Option<f64>,
    pub previous_cache_read: Option<f64>,
    pub previous_cache_write: Option<f64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExternalPricingPreview {
    pub fetched_at_ms: i64,
    pub source_url: String,
    pub items: Vec<ExternalPricingCandidate>,
    pub skipped_locked: usize,
    pub skipped_peak_off_peak: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ApplyExternalPricingInput {
    pub items: Vec<ApplyExternalPricingItem>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ApplyExternalPricingItem {
    pub model_id: String,
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_read_per_million: f64,
    #[serde(default)]
    pub cache_write_per_million: f64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ApplyExternalPricingResult {
    pub applied: usize,
    pub skipped_locked: usize,
    pub skipped_peak_off_peak: usize,
}

pub async fn status(State(service): State<ControlService>) -> Result<Json<ExternalUsageStatus>> {
    Ok(Json(service.external_usage().status().await?))
}

pub async fn get_settings(
    State(service): State<ControlService>,
) -> Result<Json<ExternalUsageSettings>> {
    Ok(Json(service.store.external_usage_settings().await?))
}

pub async fn update_settings(
    State(service): State<ControlService>,
    Json(incoming): Json<ExternalUsageSettings>,
) -> Result<Json<ExternalUsageSettings>> {
    // 只覆盖用户可编辑的配置项，保留服务端维护的同步时间戳、错误信息与删除黑名单，
    // 防止前端提交旧字段快照时意外清空黑名单或自动同步历史。
    let saved = service
        .store
        .update_external_usage_settings(|current| {
            current.enabled = incoming.enabled;
            current.merge_into_overview = incoming.merge_into_overview;
            current.sync_interval_minutes = incoming.sync_interval_minutes;
            current.foreground_sync_interval_seconds = incoming.foreground_sync_interval_seconds;
            current.enabled_sources = incoming.enabled_sources;
            current.auto_pricing_sync = incoming.auto_pricing_sync;
            current.pricing_source_url = incoming.pricing_source_url;
        })
        .await?;
    Ok(Json(saved))
}

pub async fn sync_now(State(service): State<ControlService>) -> Result<Json<SyncRunReport>> {
    Ok(Json(service.external_usage().sync_now(true).await?))
}

pub async fn clear(
    State(service): State<ControlService>,
    input: Option<Json<ClearExternalInput>>,
) -> Result<Json<ExternalStorageStats>> {
    let reset = input.is_some_and(|Json(v)| v.reset_cursors);
    Ok(Json(service.external_usage().clear(reset).await?))
}

pub async fn observed_models(
    State(service): State<ControlService>,
) -> Result<Json<Vec<ObservedExternalModel>>> {
    let rows = service.store.external_observed_models().await?;
    Ok(Json(
        rows.into_iter()
            .map(|(model_id, source, calls)| ObservedExternalModel {
                model_id,
                source,
                calls,
            })
            .collect(),
    ))
}

const MAX_PRICING_CATALOG_BYTES: usize = 16 * 1024 * 1024;

async fn fetch_pricing_catalog(store: &crate::store::Store, source_url: &str) -> Result<Value> {
    let client = crate::network::client_builder(store)
        .await?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(|e| Error::Provider(format!("failed to build pricing catalog client: {e}")))?;

    let mut current_url = crate::store::validate_public_https_dns(source_url).await?;
    let mut hops = 0usize;
    let response = loop {
        let resp = client
            .get(&current_url)
            .send()
            .await
            .map_err(|e| Error::Provider(format!("failed to fetch pricing catalog: {e}")))?;
        if resp.status().is_redirection() {
            if hops >= 5 {
                return Err(Error::Provider("too many pricing catalog redirects".into()));
            }
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Err(Error::Provider(format!(
                    "pricing catalog returned HTTP {} without Location header",
                    resp.status()
                )));
            };
            let base = url::Url::parse(&current_url)
                .map_err(|e| Error::Config(format!("invalid pricing catalog URL: {e}")))?;
            let next = base
                .join(loc)
                .map_err(|e| Error::Config(format!("invalid redirect Location: {e}")))?;
            current_url = crate::store::validate_public_https_dns(next.as_str()).await?;
            hops += 1;
            continue;
        }
        break resp;
    };
    if !response.status().is_success() {
        return Err(Error::Provider(format!(
            "pricing catalog returned HTTP {}",
            response.status()
        )));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_PRICING_CATALOG_BYTES as u64)
    {
        return Err(Error::Provider(
            "pricing catalog response exceeds 16 MiB limit".into(),
        ));
    }
    use futures_util::StreamExt;
    let mut stream = response.bytes_stream();
    let mut body = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|e| Error::Provider(format!("failed to read pricing catalog: {e}")))?;
        if body.len().saturating_add(chunk.len()) > MAX_PRICING_CATALOG_BYTES {
            return Err(Error::Provider(
                "pricing catalog response exceeds 16 MiB limit".into(),
            ));
        }
        body.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&body)
        .map_err(|e| Error::Provider(format!("invalid pricing catalog JSON: {e}")))
}

/// 解析 `models.dev` 目录并与本地定价规则比对：
/// - 跳过 `deleted_model_ids` 黑名单中的缺失模型（不作为 `"new"` 复活）；
/// - 使用 `BTreeSet` 按归一化 `model_id` 去重统计 `skipped_locked` 与 `skipped_peak_off_peak`。
fn evaluate_pricing_catalog(
    payload: &Value,
    saved: &TokenPricingSettings,
    deleted_model_ids: &[String],
) -> (Vec<ExternalPricingCandidate>, usize, usize) {
    let saved_lower_index: BTreeMap<String, String> = saved
        .models
        .keys()
        .map(|k| (k.trim().to_ascii_lowercase(), k.clone()))
        .collect();
    let deleted_set: BTreeSet<String> = deleted_model_ids
        .iter()
        .map(|k| k.trim().to_ascii_lowercase())
        .filter(|k| !k.is_empty())
        .collect();
    let mut best_by_id = BTreeMap::<String, ExternalPricingCandidate>::new();
    let mut skipped_locked = BTreeSet::<String>::new();
    let mut skipped_peak_off_peak = BTreeSet::<String>::new();

    if let Some(providers) = payload.as_object() {
        for (provider_key, provider_val) in providers {
            let Some(models) = provider_val.get("models").and_then(Value::as_object) else {
                continue;
            };
            let vendor = provider_val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(provider_key)
                .to_owned();
            for (model_key, model_val) in models {
                let Some(cost) = model_val.get("cost").and_then(Value::as_object) else {
                    continue;
                };
                let inp = cost.get("input").and_then(Value::as_f64).unwrap_or(-1.0);
                let out = cost.get("output").and_then(Value::as_f64).unwrap_or(-1.0);
                if !(inp.is_finite() && inp >= 0.0 && out.is_finite() && out >= 0.0) {
                    continue;
                }
                let cr = cost
                    .get("cache_read")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                let cw = cost
                    .get("cache_write")
                    .and_then(Value::as_f64)
                    .filter(|v| v.is_finite() && *v >= 0.0)
                    .unwrap_or(0.0);
                let id = model_key.trim().to_ascii_lowercase();
                if id.is_empty() || best_by_id.contains_key(&id) || is_free_model_id(&id) {
                    continue;
                }
                // 大小写不敏感匹配已有规则键，避免绕过 locked 或制造重复键。
                if let Some(existing_key) = saved_lower_index.get(&id) {
                    if let Some(existing) = saved.models.get(existing_key) {
                        if existing.locked {
                            skipped_locked.insert(id);
                            continue;
                        }
                        if existing.mode == PricingMode::PeakOffPeak {
                            skipped_peak_off_peak.insert(id);
                            continue;
                        }
                        if let Some(usd) = existing.usd {
                            let same = (usd.fixed.input_per_million - inp).abs() < 1e-6
                                && (usd.fixed.output_per_million - out).abs() < 1e-6
                                && (usd.fixed.cache_read_per_million - cr).abs() < 1e-6
                                && (usd.fixed.cache_write_per_million - cw).abs() < 1e-6;
                            if same {
                                continue;
                            }
                            best_by_id.insert(
                                id.clone(),
                                ExternalPricingCandidate {
                                    model_id: existing_key.clone(),
                                    display_name: model_val
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or(model_key)
                                        .to_owned(),
                                    vendor: vendor.clone(),
                                    input_per_million: inp,
                                    output_per_million: out,
                                    cache_read_per_million: cr,
                                    cache_write_per_million: cw,
                                    status: "update",
                                    previous_input: Some(usd.fixed.input_per_million),
                                    previous_output: Some(usd.fixed.output_per_million),
                                    previous_cache_read: Some(usd.fixed.cache_read_per_million),
                                    previous_cache_write: Some(usd.fixed.cache_write_per_million),
                                },
                            );
                            continue;
                        }
                        // 已有仅 CNY 的规则补写 USD 基准应标记为 update 而非 new。
                        best_by_id.insert(
                            id.clone(),
                            ExternalPricingCandidate {
                                model_id: existing_key.clone(),
                                display_name: model_val
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or(model_key)
                                    .to_owned(),
                                vendor: vendor.clone(),
                                input_per_million: inp,
                                output_per_million: out,
                                cache_read_per_million: cr,
                                cache_write_per_million: cw,
                                status: "update",
                                previous_input: None,
                                previous_output: None,
                                previous_cache_read: None,
                                previous_cache_write: None,
                            },
                        );
                        continue;
                    }
                }
                // 用户手动删除过的模型不再作为新增候选复活。
                if deleted_set.contains(&id) {
                    continue;
                }
                if match_pricing_key(&id, saved.models.keys().map(String::as_str)).is_some() {
                    // 已被父规则通过命名空间/区域/档位回退覆盖，跳过以免导入重复别名键。
                    continue;
                }
                best_by_id.insert(
                    id.clone(),
                    ExternalPricingCandidate {
                        model_id: id,
                        display_name: model_val
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or(model_key)
                            .to_owned(),
                        vendor: vendor.clone(),
                        input_per_million: inp,
                        output_per_million: out,
                        cache_read_per_million: cr,
                        cache_write_per_million: cw,
                        status: "new",
                        previous_input: None,
                        previous_output: None,
                        previous_cache_read: None,
                        previous_cache_write: None,
                    },
                );
            }
        }
    }

    (
        best_by_id.into_values().collect(),
        skipped_locked.len(),
        skipped_peak_off_peak.len(),
    )
}

pub async fn preview_pricing_sync(
    State(service): State<ControlService>,
) -> Result<Json<ExternalPricingPreview>> {
    let settings = service.store.external_usage_settings().await?;
    let source_url = settings.pricing_source_url;
    let payload = fetch_pricing_catalog(&service.store, &source_url).await?;
    let saved = service.store.pricing_settings().await?;
    let (items, skipped_locked, skipped_peak_off_peak) =
        evaluate_pricing_catalog(&payload, &saved, &settings.deleted_pricing_model_ids);

    Ok(Json(ExternalPricingPreview {
        fetched_at_ms: now_ms(),
        source_url,
        items,
        skipped_locked,
        skipped_peak_off_peak,
    }))
}

pub async fn apply_pricing_sync(
    State(service): State<ControlService>,
    Json(input): Json<ApplyExternalPricingInput>,
) -> Result<Json<ApplyExternalPricingResult>> {
    let result = service
        .store
        .apply_pricing_sync_atomic(|saved, _| {
            let saved_lower_index: BTreeMap<String, String> = saved
                .models
                .keys()
                .map(|k| (k.trim().to_ascii_lowercase(), k.clone()))
                .collect();
            let mut seen = BTreeSet::<String>::new();
            let mut updates = Vec::new();
            let mut applied_keys = Vec::new();
            let mut skipped_locked = BTreeSet::<String>::new();
            let mut skipped_peak_off_peak = BTreeSet::<String>::new();
            for item in input.items {
                let lower = item.model_id.trim().to_ascii_lowercase();
                if lower.is_empty() || !seen.insert(lower.clone()) {
                    continue;
                }
                let target_key = saved_lower_index
                    .get(&lower)
                    .cloned()
                    .unwrap_or_else(|| lower.clone());
                let existing = saved.models.get(&target_key);
                // 在写锁内基于最新库快照判断锁定与峰谷规则，彻底消除并发覆盖与强制解锁竞态。
                if existing.is_some_and(|rule| rule.locked) {
                    skipped_locked.insert(lower);
                    continue;
                }
                if existing.is_some_and(|rule| rule.mode == PricingMode::PeakOffPeak) {
                    skipped_peak_off_peak.insert(lower);
                    continue;
                }
                if !(item.input_per_million.is_finite()
                    && item.input_per_million >= 0.0
                    && item.output_per_million.is_finite()
                    && item.output_per_million >= 0.0
                    && item.cache_read_per_million.is_finite()
                    && item.cache_read_per_million >= 0.0
                    && item.cache_write_per_million.is_finite()
                    && item.cache_write_per_million >= 0.0)
                {
                    return Err(Error::Config(format!(
                        "invalid pricing values for model '{}'",
                        target_key
                    )));
                }
                let price = TokenPrice {
                    input_per_million: item.input_per_million,
                    output_per_million: item.output_per_million,
                    cache_read_per_million: item.cache_read_per_million,
                    cache_write_per_million: item.cache_write_per_million,
                };
                let usd_book = CurrencyPricing {
                    fixed: price,
                    peak: price,
                    off_peak: price,
                };
                let next = match existing {
                    Some(rule) => ModelTokenPricing {
                        mode: rule.mode,
                        cny: rule.cny,
                        usd: Some(usd_book),
                        schedule: rule.schedule.clone(),
                        locked: false,
                        source: Some("models_dev".into()),
                    },
                    None => ModelTokenPricing {
                        mode: PricingMode::Fixed,
                        cny: None,
                        usd: Some(usd_book),
                        schedule: PeakSchedule::default(),
                        locked: false,
                        source: Some("models_dev".into()),
                    },
                };
                applied_keys.push(target_key.clone());
                updates.push((target_key, next));
            }
            let applied = updates.len();
            Ok((
                updates,
                applied_keys,
                ApplyExternalPricingResult {
                    applied,
                    skipped_locked: skipped_locked.len(),
                    skipped_peak_off_peak: skipped_peak_off_peak.len(),
                },
            ))
        })
        .await?;
    Ok(Json(result))
}

impl ControlService {
    /// 启动后台非阻塞 `models.dev` 参考价自动同步调度器：
    /// 仅当 `auto_pricing_sync == true` 且距上次成功已满 24 小时时拉取目录，
    /// 且**只自动新增**缺失、非免费、不在删除黑名单内的固定美元参考价，绝不覆盖已有规则。
    pub fn spawn_pricing_sync_scheduler(&self) {
        let service = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(AUTO_PRICING_STARTUP_DELAY).await;
            let mut interval = tokio::time::interval(AUTO_PRICING_CHECK_INTERVAL);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                interval.tick().await;
                if let Err(error) = service.run_auto_pricing_sync_if_due().await {
                    tracing::warn!(%error, "automatic pricing catalog sync failed");
                }
            }
        });
    }

    async fn run_auto_pricing_sync_if_due(&self) -> Result<()> {
        let settings = self.store.external_usage_settings().await?;
        if !settings.auto_pricing_sync {
            return Ok(());
        }
        let now = now_ms();
        if settings
            .last_pricing_sync_at_ms
            .is_some_and(|ts| now.saturating_sub(ts) < AUTO_PRICING_MIN_INTERVAL_MS)
        {
            return Ok(());
        }
        let payload = match fetch_pricing_catalog(&self.store, &settings.pricing_source_url).await {
            Ok(value) => value,
            Err(error) => {
                let _ = self
                    .store
                    .record_pricing_sync_result(None, Some(error.to_string()))
                    .await;
                return Err(error);
            }
        };
        // 网络拉取完成后在写锁内基于最新设置与定价重算新增项，避免并发关闭开关、手动删除或锁定被覆盖。
        let outcome = self
            .store
            .apply_pricing_sync_atomic(|saved, latest_ext| {
                if !latest_ext.auto_pricing_sync {
                    return Ok((Vec::new(), Vec::new(), None));
                }
                let (items, _, _) = evaluate_pricing_catalog(
                    &payload,
                    saved,
                    &latest_ext.deleted_pricing_model_ids,
                );
                let mut updates = Vec::new();
                for item in items {
                    if item.status != "new" {
                        continue;
                    }
                    let price = TokenPrice {
                        input_per_million: item.input_per_million,
                        output_per_million: item.output_per_million,
                        cache_read_per_million: item.cache_read_per_million,
                        cache_write_per_million: item.cache_write_per_million,
                    };
                    let usd_book = CurrencyPricing {
                        fixed: price,
                        peak: price,
                        off_peak: price,
                    };
                    updates.push((
                        item.model_id,
                        ModelTokenPricing {
                            mode: PricingMode::Fixed,
                            cny: None,
                            usd: Some(usd_book),
                            schedule: PeakSchedule::default(),
                            locked: false,
                            source: Some("models_dev".into()),
                        },
                    ));
                }
                let added = updates.len();
                Ok((updates, Vec::new(), Some(added)))
            })
            .await;
        match outcome {
            Ok(Some(added)) => {
                let _ = self
                    .store
                    .record_pricing_sync_result(Some(now_ms()), None)
                    .await;
                if added > 0 {
                    tracing::info!(added, "auto-synced new models.dev reference prices");
                }
                Ok(())
            }
            Ok(None) => Ok(()),
            Err(error) => {
                let _ = self
                    .store
                    .record_pricing_sync_result(None, Some(error.to_string()))
                    .await;
                Err(error)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_catalog_dedups_skips_and_respects_deleted_blacklist() {
        let mut saved = TokenPricingSettings::default();
        let locked_price = TokenPrice {
            input_per_million: 3.0,
            output_per_million: 15.0,
            cache_read_per_million: 0.3,
            cache_write_per_million: 3.75,
        };
        saved.models.insert(
            "claude-sonnet-4".into(),
            ModelTokenPricing {
                mode: PricingMode::Fixed,
                cny: None,
                usd: Some(CurrencyPricing {
                    fixed: locked_price,
                    peak: locked_price,
                    off_peak: locked_price,
                }),
                schedule: PeakSchedule::default(),
                locked: true,
                source: Some("manual".into()),
            },
        );
        saved.models.insert(
            "deepseek-chat".into(),
            ModelTokenPricing {
                mode: PricingMode::PeakOffPeak,
                cny: None,
                usd: Some(CurrencyPricing {
                    fixed: locked_price,
                    peak: locked_price,
                    off_peak: locked_price,
                }),
                schedule: PeakSchedule::default(),
                locked: false,
                source: Some("manual".into()),
            },
        );

        let payload = serde_json::json!({
            "provider_a": {
                "name": "Provider A",
                "models": {
                    "claude-sonnet-4": { "cost": { "input": 3.0, "output": 15.0 } },
                    "deepseek-chat": { "cost": { "input": 0.2, "output": 0.8 } },
                    "deleted-model": { "cost": { "input": 1.0, "output": 2.0 } },
                    "brand-new-model": { "cost": { "input": 0.5, "output": 1.5 } }
                }
            },
            "provider_b": {
                "name": "Provider B",
                "models": {
                    "CLAUDE-SONNET-4": { "cost": { "input": 3.0, "output": 15.0 } },
                    "deepseek-chat": { "cost": { "input": 0.2, "output": 0.8 } },
                    "brand-new-model": { "cost": { "input": 0.5, "output": 1.5 } }
                }
            }
        });

        let (items, skipped_locked, skipped_peak) =
            evaluate_pricing_catalog(&payload, &saved, &["Deleted-Model".into()]);
        assert_eq!(skipped_locked, 1, "同一锁定模型跨多供应商不应重复计数");
        assert_eq!(skipped_peak, 1, "同一峰谷模型跨多供应商不应重复计数");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].model_id, "brand-new-model");
        assert_eq!(items[0].status, "new");
    }
}
