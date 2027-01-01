//! 按模型的价格规则：类型、校验与持久化。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::store::{now_ms, Store};
use crate::Result;

use super::{LEGACY_PRICING_SETTINGS_KEY, MODEL_PRICING_SETTINGS_KEY};

const MAX_PEAK_WINDOWS: usize = 12;

/// 一组 Token 单价（每百万 token）。
///
/// `input_per_million` 指**缓存未命中**的输入，`cache_read_per_million` 指
/// **缓存命中**的输入，`cache_write_per_million` 指**缓存写入**的输入（缺省 0）。
/// 缺省价是 0：价格只能由用户为一个具体模型写明，代码不预填任何厂商的价。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct TokenPrice {
    pub input_per_million: f64,
    pub output_per_million: f64,
    pub cache_read_per_million: f64,
    pub cache_write_per_million: f64,
}

/// 人民币与美元默认参考折算汇率：1 USD = 6.7 CNY。
pub const USD_TO_CNY_RATE: f64 = 6.7;

impl TokenPrice {
    /// 全 0：还没定价时的显式值。
    pub const fn zero() -> Self {
        Self {
            input_per_million: 0.0,
            output_per_million: 0.0,
            cache_read_per_million: 0.0,
            cache_write_per_million: 0.0,
        }
    }
}

impl Default for TokenPrice {
    fn default() -> Self {
        Self::zero()
    }
}

/// 首页「价值估算」使用的计价模式。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PricingMode {
    /// 全时段使用同一组单价。
    Fixed,
    /// 按高峰 / 低谷时段分别计价。
    PeakOffPeak,
}

/// 单个高峰时间窗口（固定按中国东八区 UTC+8 `HH:MM` 计，允许 `end < start` 表示跨午夜）。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
pub struct PeakTimeWindow {
    pub start: String,
    pub end: String,
}

/// 高峰 / 低谷计价的生效日期与时段（严格以中国东八区 UTC+8 为基准）。
#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct PeakSchedule {
    /// 适用星期（1 = 周一 .. 7 = 周日）。
    pub weekdays: Vec<u8>,
    /// 东八区高峰时段列表；为空时全天按低谷单价计算。
    pub peak_windows: Vec<PeakTimeWindow>,
    /// 是否跳过中国法定节假日（2026–2027 落在周一至周五的节假日全天按低谷价计算）。
    pub exclude_cn_holidays: bool,
}

impl Default for PeakSchedule {
    /// 默认对应中国标准工作时段：东八区周一至周五 09:00-12:00、14:00-18:00。
    fn default() -> Self {
        Self {
            weekdays: vec![1, 2, 3, 4, 5],
            peak_windows: vec![
                PeakTimeWindow {
                    start: "09:00".to_owned(),
                    end: "12:00".to_owned(),
                },
                PeakTimeWindow {
                    start: "14:00".to_owned(),
                    end: "18:00".to_owned(),
                },
            ],
            exclude_cn_holidays: false,
        }
    }
}

impl PeakSchedule {
    /// 规范化并校验星期与时间段格式。
    fn validate_and_normalize(&mut self, mode: PricingMode) -> Result<()> {
        for &day in &self.weekdays {
            if !(1..=7).contains(&day) {
                return Err(crate::Error::Config(format!(
                    "peak schedule weekday {day} must be between 1 and 7"
                )));
            }
        }
        self.weekdays.sort_unstable();
        self.weekdays.dedup();

        if self.peak_windows.len() > MAX_PEAK_WINDOWS {
            return Err(crate::Error::Config(format!(
                "peak schedule supports at most {MAX_PEAK_WINDOWS} time windows"
            )));
        }

        if mode == PricingMode::PeakOffPeak
            && !self.peak_windows.is_empty()
            && self.weekdays.is_empty()
        {
            return Err(crate::Error::Config(
                "peak schedule must include at least one weekday when peak windows are configured"
                    .into(),
            ));
        }

        for window in &mut self.peak_windows {
            let start = parse_hhmm(&window.start, false)?;
            let end = parse_hhmm(&window.end, true)?;
            if start == end {
                return Err(crate::Error::Config(
                    "peak time window start and end must differ".into(),
                ));
            }
            window.start = format_hhmm(start);
            window.end = format_hhmm(end);
        }

        Ok(())
    }
}

fn parse_hhmm(raw: &str, allow_end_of_day: bool) -> Result<u16> {
    let trimmed = raw.trim();
    let Some((hour_text, minute_text)) = trimmed.split_once(':') else {
        return Err(crate::Error::Config(format!(
            "invalid peak time '{trimmed}', expected HH:MM"
        )));
    };
    if hour_text.is_empty()
        || minute_text.is_empty()
        || hour_text.len() > 2
        || minute_text.len() != 2
        || !hour_text.chars().all(|ch| ch.is_ascii_digit())
        || !minute_text.chars().all(|ch| ch.is_ascii_digit())
    {
        return Err(crate::Error::Config(format!(
            "invalid peak time '{trimmed}', expected HH:MM"
        )));
    }
    let hour: u16 = hour_text
        .parse()
        .map_err(|_| crate::Error::Config(format!("invalid peak time '{trimmed}'")))?;
    let minute: u16 = minute_text
        .parse()
        .map_err(|_| crate::Error::Config(format!("invalid peak time '{trimmed}'")))?;

    if allow_end_of_day && hour == 24 && minute == 0 {
        return Ok(24 * 60);
    }
    if hour >= 24 || minute >= 60 {
        return Err(crate::Error::Config(format!(
            "peak time '{trimmed}' is out of range (00:00-24:00)"
        )));
    }
    let total = hour * 60 + minute;
    if allow_end_of_day && total == 0 {
        return Err(crate::Error::Config(
            "peak time window end must be after 00:00".into(),
        ));
    }
    Ok(total)
}

fn format_hhmm(total_minutes: u16) -> String {
    format!("{:02}:{:02}", total_minutes / 60, total_minutes % 60)
}

/// 单一币种下的整套价格。
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct CurrencyPricing {
    /// 「固定单价」模式使用的价格。
    pub fixed: TokenPrice,
    /// 高峰时段价格。
    pub peak: TokenPrice,
    /// 低谷时段价格。
    pub off_peak: TokenPrice,
}

impl CurrencyPricing {
    /// 全 0：还没定价时的显式值。
    pub const fn zero() -> Self {
        Self {
            fixed: TokenPrice::zero(),
            peak: TokenPrice::zero(),
            off_peak: TokenPrice::zero(),
        }
    }
}

impl Default for CurrencyPricing {
    fn default() -> Self {
        Self::zero()
    }
}

/// 一个模型的价格规则。两个币种各自维护完整的价格，界面语言决定用哪一套；
/// `None` 表示这个币种还没定价——它不是"价格为零"，未定价的用量不计入金额。
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct ModelTokenPricing {
    pub mode: PricingMode,
    /// 人民币价格。
    pub cny: Option<CurrencyPricing>,
    /// 美元价格。
    pub usd: Option<CurrencyPricing>,
    /// 高峰 / 低谷时段规则（按东八区 UTC+8 计算）。
    pub schedule: PeakSchedule,
    /// 用户是否手动锁定该规则：开启后外部参考价同步（如 `models.dev`）不会覆盖它。
    pub locked: bool,
    /// 价格来源标记：`manual` / `preset` / `models_dev`。
    pub source: Option<String>,
}

impl Default for ModelTokenPricing {
    /// 新建模型的初始草稿：固定单价，两个币种都还没定价，时段默认东八区工作日工作时段。
    fn default() -> Self {
        Self {
            mode: PricingMode::Fixed,
            cny: None,
            usd: None,
            schedule: PeakSchedule::default(),
            locked: false,
            source: None,
        }
    }
}

impl ModelTokenPricing {
    /// 单价必须是有限、非负的数字，且峰谷时段格式合法。
    fn validate_and_normalize(&mut self) -> Result<()> {
        for (currency, pricing) in [("cny", self.cny), ("usd", self.usd)] {
            let Some(pricing) = pricing else { continue };
            for (slot, price) in [
                ("fixed", pricing.fixed),
                ("peak", pricing.peak),
                ("off_peak", pricing.off_peak),
            ] {
                for (field, value) in [
                    ("input_per_million", price.input_per_million),
                    ("output_per_million", price.output_per_million),
                    ("cache_read_per_million", price.cache_read_per_million),
                    ("cache_write_per_million", price.cache_write_per_million),
                ] {
                    if !value.is_finite() || value < 0.0 {
                        return Err(crate::Error::Config(format!(
                            "price {currency}.{slot}.{field} must be a finite, non-negative number"
                        )));
                    }
                }
            }
        }
        self.schedule.validate_and_normalize(self.mode)?;
        Ok(())
    }
}

/// 首页「价值估算」的价格设置：按模型分开计价。
///
/// 优先按模型名称（`model_id`）统一配置，同时兼容读取历史上按 `model_hash` 保存的条目；
/// 没有规则的模型就是未定价——不存在全局回退价，也不从模型家族自动猜测价格。
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(default)]
pub struct TokenPricingSettings {
    pub models: BTreeMap<String, ModelTokenPricing>,
}

impl Store {
    /// 已定价模型的规则表。缺失、空对象、或旧版残留都读成空表。
    ///
    /// 读不出来时按空表处理：这个结构里有闭合枚举（`mode`）与可空币种，旧版本或
    /// 外部工具写下的行可能读不回。把错误抛出去会让保存与删除也一起失败——它们都
    /// 先读这一行——用户就只能手工改库。与 `read_proxy_settings` 同样的取舍。
    async fn load_pricing_settings_uncached(&self) -> Result<TokenPricingSettings> {
        let value = sqlx::query_scalar::<_, String>(
            "SELECT value_json FROM service_settings WHERE setting_key = ?",
        )
        .bind(MODEL_PRICING_SETTINGS_KEY)
        .fetch_optional(&self.pool)
        .await?;
        Ok(value
            .map(|value| read_model_token_pricing(&value))
            .unwrap_or_default())
    }

    pub async fn pricing_settings(&self) -> Result<TokenPricingSettings> {
        self.settings_cache
            .pricing
            .get_or_load_async(MODEL_PRICING_SETTINGS_KEY, || {
                self.load_pricing_settings_uncached()
            })
            .await
    }

    /// 保存（或覆盖）一个模型的价格规则，返回合并后的完整规则表。
    ///
    /// 读回、合并、写回都在同一把写锁内完成：两个模型各自保存时，第二个进入锁时
    /// 读到的已经是第一个写好的表，不会把对方刚保存的规则撤掉。保存成功同时清掉
    /// 旧版的全局价格键——"一套价给所有模型"的语义已被按模型规则取代。
    pub async fn set_model_pricing(
        &self,
        model_key: &str,
        mut pricing: ModelTokenPricing,
    ) -> Result<TokenPricingSettings> {
        validate_model_key(model_key)?;
        pricing.validate_and_normalize()?;
        let _write = self.writes.lock().await;
        let mut settings = self.load_pricing_settings_uncached().await?;
        settings.models.insert(model_key.to_owned(), pricing);
        let value_json = serde_json::to_string(&settings)?;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(MODEL_PRICING_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM service_settings WHERE setting_key = ?")
            .bind(LEGACY_PRICING_SETTINGS_KEY)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.settings_cache.pricing.invalidate();
        Ok(settings)
    }

    /// 在单把写锁与单事务内批量合并写入多条模型定价规则，避免逐条序列化与部分成功。
    pub async fn apply_pricing_updates(
        &self,
        updates: Vec<(String, ModelTokenPricing)>,
    ) -> Result<TokenPricingSettings> {
        if updates.is_empty() {
            return self.pricing_settings().await;
        }
        let _write = self.writes.lock().await;
        let mut settings = self.load_pricing_settings_uncached().await?;
        for (model_key, mut pricing) in updates {
            validate_model_key(&model_key)?;
            pricing.validate_and_normalize()?;
            settings.models.insert(model_key, pricing);
        }
        let value_json = serde_json::to_string(&settings)?;
        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(MODEL_PRICING_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&mut *transaction)
        .await?;
        sqlx::query("DELETE FROM service_settings WHERE setting_key = ?")
            .bind(LEGACY_PRICING_SETTINGS_KEY)
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        self.settings_cache.pricing.invalidate();
        Ok(settings)
    }

    /// 在单把写锁与 `BEGIN IMMEDIATE` 单事务内，基于最新未缓存定价与外部设置决定更新并同步维护删除黑名单，
    /// 彻底消除并发锁定/峰谷/删除竞态与跨表非原子写入。
    pub async fn apply_pricing_sync_atomic<F, R>(&self, build: F) -> Result<R>
    where
        F: FnOnce(
            &TokenPricingSettings,
            &super::ExternalUsageSettings,
        ) -> Result<(Vec<(String, ModelTokenPricing)>, Vec<String>, R)>,
    {
        let _write = self.writes.lock().await;
        let mut pricing_settings = self.load_pricing_settings_uncached().await?;
        let raw_ext: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM service_settings WHERE setting_key = ?")
                .bind(super::EXTERNAL_USAGE_SETTINGS_KEY)
                .fetch_optional(&self.pool)
                .await?;
        let mut ext_settings = match raw_ext {
            Some(raw) => serde_json::from_str::<super::ExternalUsageSettings>(&raw).unwrap_or_else(
                |error| {
                    tracing::warn!(%error, "corrupted external_usage_settings JSON; falling back to defaults");
                    super::ExternalUsageSettings::default()
                },
            ),
            None => super::ExternalUsageSettings::default(),
        };
        if super::validate_pricing_source_url(&ext_settings.pricing_source_url).is_err() {
            ext_settings.pricing_source_url = super::DEFAULT_PRICING_SOURCE_URL.into();
        }
        let (updates, unmark_deleted, outcome) = build(&pricing_settings, &ext_settings)?;
        if updates.is_empty() && unmark_deleted.is_empty() {
            return Ok(outcome);
        }
        let has_pricing_updates = !updates.is_empty();
        for (model_key, mut pricing) in updates {
            validate_model_key(&model_key)?;
            pricing.validate_and_normalize()?;
            pricing_settings.models.insert(model_key, pricing);
        }
        let unmark_set: std::collections::BTreeSet<String> = unmark_deleted
            .into_iter()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        let before_len = ext_settings.deleted_pricing_model_ids.len();
        if !unmark_set.is_empty() {
            ext_settings
                .deleted_pricing_model_ids
                .retain(|k| !unmark_set.contains(k));
        }
        let ext_changed = ext_settings.deleted_pricing_model_ids.len() != before_len;

        let mut transaction = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        let now = now_ms();
        if has_pricing_updates {
            sqlx::query(
                "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
            )
            .bind(MODEL_PRICING_SETTINGS_KEY)
            .bind(serde_json::to_string(&pricing_settings)?)
            .bind(now)
            .execute(&mut *transaction)
            .await?;
            sqlx::query("DELETE FROM service_settings WHERE setting_key = ?")
                .bind(LEGACY_PRICING_SETTINGS_KEY)
                .execute(&mut *transaction)
                .await?;
        }
        if ext_changed {
            sqlx::query(
                "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
            )
            .bind(super::EXTERNAL_USAGE_SETTINGS_KEY)
            .bind(serde_json::to_string(&ext_settings)?)
            .bind(now)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        if has_pricing_updates {
            self.settings_cache.pricing.invalidate();
        }
        if ext_changed {
            self.settings_cache.external_usage.invalidate();
        }
        Ok(outcome)
    }

    /// 删除一个模型的价格规则，返回合并后的完整规则表与是否确实删除了记录。
    ///
    /// 删除不存在的规则是空操作：不报错，也不写库（且不污染自动同步删除黑名单）。
    pub async fn remove_model_pricing(&self, model_key: &str) -> Result<TokenPricingSettings> {
        let (settings, _) = self.remove_model_pricing_checked(model_key).await?;
        Ok(settings)
    }

    pub async fn remove_model_pricing_checked(
        &self,
        model_key: &str,
    ) -> Result<(TokenPricingSettings, bool)> {
        validate_model_key(model_key)?;
        let _write = self.writes.lock().await;
        let mut settings = self.load_pricing_settings_uncached().await?;
        if settings.models.remove(model_key).is_none() {
            return Ok((settings, false));
        }
        let value_json = serde_json::to_string(&settings)?;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(MODEL_PRICING_SETTINGS_KEY)
        .bind(value_json)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        self.settings_cache.pricing.invalidate();
        Ok((settings, true))
    }
}

/// 读回按模型价格表；读不动就当成空表，让下一次保存能把坏行覆盖掉。
fn read_model_token_pricing(value: &str) -> TokenPricingSettings {
    serde_json::from_str(value).unwrap_or_else(|error| {
        tracing::warn!(%error, "ignoring unreadable model token pricing settings");
        TokenPricingSettings::default()
    })
}

/// 价格规则键（模型名称或历史兼容标识）必须非空、无前后空白且不含控制字符。
/// 静默 trim 会造出看不见的重复键。
fn validate_model_key(model_key: &str) -> Result<()> {
    if model_key.is_empty()
        || model_key.trim() != model_key
        || model_key.chars().any(char::is_control)
    {
        return Err(crate::Error::Config(
            "model pricing key must be a non-empty identifier without leading/trailing whitespace or control characters".into(),
        ));
    }
    Ok(())
}
