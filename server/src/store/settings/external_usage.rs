//! 外部 Agent 会话日志同步设置持久化（存储在 `service_settings` KV 表）。

use serde::{Deserialize, Serialize};

use crate::{
    store::{now_ms, Store},
    Error, Result,
};

use super::EXTERNAL_USAGE_SETTINGS_KEY;

pub const DEFAULT_SYNC_INTERVAL_MINUTES: u64 = 10;
pub const DEFAULT_FOREGROUND_SYNC_INTERVAL_SECONDS: u64 = 5;
pub const ALLOWED_FOREGROUND_SYNC_INTERVALS: &[u64] = &[0, 2, 5, 10, 30, 60];
pub const DEFAULT_PRICING_SOURCE_URL: &str = "https://models.dev/api.json";

/// 所有可开关的外部 Agent 来源标识（对应主栏 17 个图标 + 3 个扩展项）。
pub const ALL_EXTERNAL_SOURCES: &[&str] = &[
    "claude_code",
    "opencode",
    "deepseek_harness",
    "antigravity",
    "workbuddy",
    "zcode",
    "qoder_cli",
    "codex",
    "gemini_cli",
    "grok_build",
    "pi",
    "minimax_code",
    "kimi_code",
    "oh_my_pi",
    "github_copilot_cli",
    "codebuddy_cli",
    "step_code",
    "claude_desktop",
    "openclaw",
    "hermes",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(default)]
pub struct ExternalUsageSettings {
    /// 总开关：默认关闭，仅统计 BYOK 自身出口流量，零额外磁盘扫描。
    pub enabled: bool,
    /// 开启总开关时，是否把外部会话日志合并进概览与调用页统计。
    pub merge_into_overview: bool,
    /// 后台增量同步周期（分钟）；`0` 表示仅手动触发。
    pub sync_interval_minutes: u64,
    /// 前台停留在概览 / 调用页且窗口可见获焦时的增量加扫间隔（秒）；`0` 表示关闭前台加扫。
    pub foreground_sync_interval_seconds: u64,
    /// 已启用扫描的 Agent 来源 ID 列表。
    pub enabled_sources: Vec<String>,
    /// 是否允许同步外部参考定价（默认仅手动触发预览）。
    pub auto_pricing_sync: bool,
    /// 参考定价目录地址（默认 `https://models.dev/api.json`）。
    pub pricing_source_url: String,
    /// 最近一次自动定价同步成功时间（毫秒时间戳）。
    pub last_pricing_sync_at_ms: Option<i64>,
    /// 最近一次自动定价同步失败原因（供前端排查，不阻断启动）。
    pub last_pricing_sync_error: Option<String>,
    /// 用户手动删除过的定价模型 ID 黑名单（小写归一化）：自动/预览同步不再将其作为新增复活。
    pub deleted_pricing_model_ids: Vec<String>,
}

impl Default for ExternalUsageSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            merge_into_overview: true,
            sync_interval_minutes: DEFAULT_SYNC_INTERVAL_MINUTES,
            foreground_sync_interval_seconds: DEFAULT_FOREGROUND_SYNC_INTERVAL_SECONDS,
            enabled_sources: vec![
                "claude_code".into(),
                "codex".into(),
                "opencode".into(),
                "gemini_cli".into(),
                "deepseek_harness".into(),
                "antigravity".into(),
                "workbuddy".into(),
                "zcode".into(),
                "codebuddy_cli".into(),
                "qoder_cli".into(),
            ],
            auto_pricing_sync: false,
            pricing_source_url: DEFAULT_PRICING_SOURCE_URL.into(),
            last_pricing_sync_at_ms: None,
            last_pricing_sync_error: None,
            deleted_pricing_model_ids: Vec::new(),
        }
    }
}

impl ExternalUsageSettings {
    pub fn validate_and_normalize(mut self) -> Result<Self> {
        if self.sync_interval_minutes > 1_440 {
            return Err(Error::Config(
                "external usage sync interval must be between 0 and 1440 minutes".into(),
            ));
        }
        if !ALLOWED_FOREGROUND_SYNC_INTERVALS.contains(&self.foreground_sync_interval_seconds) {
            return Err(Error::Config(
                "foreground sync interval must be one of 0, 2, 5, 10, 30, or 60 seconds".into(),
            ));
        }
        let mut normalized = Vec::new();
        for source in self.enabled_sources {
            let trimmed = source.trim().to_ascii_lowercase();
            if ALL_EXTERNAL_SOURCES.contains(&trimmed.as_str())
                && !normalized.iter().any(|existing| existing == &trimmed)
            {
                normalized.push(trimmed);
            }
        }
        self.enabled_sources = normalized;
        let url = self.pricing_source_url.trim();
        if url.is_empty() {
            self.pricing_source_url = DEFAULT_PRICING_SOURCE_URL.into();
        } else {
            self.pricing_source_url = validate_pricing_source_url(url)?;
        }
        let mut deduped = Vec::new();
        for raw in self.deleted_pricing_model_ids {
            let trimmed = raw.trim().to_ascii_lowercase();
            if !trimmed.is_empty() && !deduped.iter().any(|existing| existing == &trimmed) {
                deduped.push(trimmed);
            }
        }
        // 超过上限时保留最新删除的 2000 条，避免新删模型因截断静默失效。
        if deduped.len() > 2_000 {
            let drop_count = deduped.len() - 2_000;
            deduped.drain(0..drop_count);
        }
        self.deleted_pricing_model_ids = deduped;
        Ok(self)
    }

    pub fn is_source_enabled(&self, source: &str) -> bool {
        self.enabled && self.enabled_sources.iter().any(|item| item == source)
    }

    pub fn merges_external(&self) -> bool {
        self.enabled && self.merge_into_overview
    }
}

impl Store {
    pub async fn external_usage_settings(&self) -> Result<ExternalUsageSettings> {
        self.settings_cache
            .external_usage
            .get_or_load_async(EXTERNAL_USAGE_SETTINGS_KEY, || async {
                let raw: Option<String> = sqlx::query_scalar(
                    "SELECT value_json FROM service_settings WHERE setting_key = ?",
                )
                .bind(EXTERNAL_USAGE_SETTINGS_KEY)
                .fetch_optional(&self.pool)
                .await?;
                let Some(raw) = raw else {
                    return Ok(ExternalUsageSettings::default());
                };
                match serde_json::from_str::<ExternalUsageSettings>(&raw) {
                    Ok(mut parsed) => {
                        if let Err(error) = validate_pricing_source_url(&parsed.pricing_source_url)
                        {
                            tracing::warn!(%error, "invalid stored pricing_source_url; resetting to default");
                            parsed.pricing_source_url = DEFAULT_PRICING_SOURCE_URL.into();
                        }
                        Ok(parsed)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "corrupted external_usage_settings JSON; falling back to defaults");
                        Ok(ExternalUsageSettings::default())
                    }
                }
            })
            .await
    }

    pub async fn set_external_usage_settings(
        &self,
        settings: ExternalUsageSettings,
    ) -> Result<ExternalUsageSettings> {
        let normalized = settings.validate_and_normalize()?;
        let _write = self.writes.lock().await;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) \
             ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(EXTERNAL_USAGE_SETTINGS_KEY)
        .bind(serde_json::to_string(&normalized)?)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        self.settings_cache.external_usage.invalidate();
        Ok(normalized)
    }

    /// 在写锁内原子读取最新库内设置、执行变更、校验落盘并失效读缓存，
    /// 避免后台任务（如自动定价同步）覆盖用户并发修改的开关或扫描周期。
    pub async fn update_external_usage_settings<F>(
        &self,
        mutate: F,
    ) -> Result<ExternalUsageSettings>
    where
        F: FnOnce(&mut ExternalUsageSettings),
    {
        let _write = self.writes.lock().await;
        let raw: Option<String> =
            sqlx::query_scalar("SELECT value_json FROM service_settings WHERE setting_key = ?")
                .bind(EXTERNAL_USAGE_SETTINGS_KEY)
                .fetch_optional(&self.pool)
                .await?;
        let mut current = match raw {
            Some(raw) => serde_json::from_str::<ExternalUsageSettings>(&raw).unwrap_or_else(|error| {
                tracing::warn!(%error, "corrupted external_usage_settings JSON; falling back to defaults");
                ExternalUsageSettings::default()
            }),
            None => ExternalUsageSettings::default(),
        };
        if validate_pricing_source_url(&current.pricing_source_url).is_err() {
            current.pricing_source_url = DEFAULT_PRICING_SOURCE_URL.into();
        }
        mutate(&mut current);
        let normalized = current.validate_and_normalize()?;
        sqlx::query(
            "INSERT INTO service_settings(setting_key, value_json, updated_at_ms) VALUES (?, ?, ?) \
             ON CONFLICT(setting_key) DO UPDATE SET value_json = excluded.value_json, updated_at_ms = excluded.updated_at_ms",
        )
        .bind(EXTERNAL_USAGE_SETTINGS_KEY)
        .bind(serde_json::to_string(&normalized)?)
        .bind(now_ms())
        .execute(&self.pool)
        .await?;
        self.settings_cache.external_usage.invalidate();
        Ok(normalized)
    }

    /// 批量移出定价删除黑名单（手动勾选应用参考价时使用，仅执行一次写锁落盘）。
    pub async fn unmark_pricing_models_deleted(&self, model_keys: &[String]) -> Result<()> {
        let targets: std::collections::BTreeSet<String> = model_keys
            .iter()
            .map(|k| k.trim().to_ascii_lowercase())
            .filter(|k| !k.is_empty())
            .collect();
        if targets.is_empty() {
            return Ok(());
        }
        self.update_external_usage_settings(|settings| {
            settings
                .deleted_pricing_model_ids
                .retain(|k| !targets.contains(k));
        })
        .await?;
        Ok(())
    }

    /// 记录最近一次自动定价同步结果（成功时清空错误并更新时间戳，失败时仅记录错误）。
    pub async fn record_pricing_sync_result(
        &self,
        synced_at_ms: Option<i64>,
        error: Option<String>,
    ) -> Result<()> {
        self.update_external_usage_settings(|settings| {
            if let Some(ts) = synced_at_ms {
                settings.last_pricing_sync_at_ms = Some(ts);
            }
            settings.last_pricing_sync_error = error;
        })
        .await?;
        Ok(())
    }

    /// 记录用户手动删除的定价模型 ID 至黑名单（自动同步时不再复活）。
    pub async fn mark_pricing_model_deleted(&self, model_key: &str) -> Result<()> {
        let lower = model_key.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Ok(());
        }
        self.update_external_usage_settings(|settings| {
            if !settings
                .deleted_pricing_model_ids
                .iter()
                .any(|k| k == &lower)
            {
                settings.deleted_pricing_model_ids.push(lower);
            }
        })
        .await?;
        Ok(())
    }

    /// 用户手动重新保存/添加某模型定价时，将其移出黑名单。
    pub async fn unmark_pricing_model_deleted(&self, model_key: &str) -> Result<()> {
        let lower = model_key.trim().to_ascii_lowercase();
        if lower.is_empty() {
            return Ok(());
        }
        self.update_external_usage_settings(|settings| {
            settings.deleted_pricing_model_ids.retain(|k| k != &lower);
        })
        .await?;
        Ok(())
    }
}

/// 校验参考定价目录 URL：仅允许无 userinfo 的 HTTPS 公网目标，拦截尾随点域名与 IPv4-mapped IPv6 绕过。
pub fn validate_pricing_source_url(raw: &str) -> Result<String> {
    let url = raw.trim();
    let parsed = url::Url::parse(url)
        .map_err(|_| Error::Config("pricing_source_url must be a valid URL".into()))?;
    if parsed.scheme() != "https" {
        return Err(Error::Config("pricing_source_url must use https".into()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(Error::Config(
            "pricing_source_url must not contain credentials".into(),
        ));
    }
    let Some(host) = parsed.host_str() else {
        return Err(Error::Config(
            "pricing_source_url must include a host".into(),
        ));
    };
    let host_lower = host.trim_end_matches('.').to_ascii_lowercase();
    if host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return Err(Error::Config(
            "pricing_source_url must not target local hosts".into(),
        ));
    }
    if let Ok(ip) = host
        .trim_matches(|c| c == '[' || c == ']')
        .parse::<std::net::IpAddr>()
    {
        if is_forbidden_ip(ip) {
            return Err(Error::Config(
                "pricing_source_url must not target private or loopback IP addresses".into(),
            ));
        }
    }
    Ok(url.to_owned())
}

/// 异步校验公网 HTTPS 目标的字面量与 DNS 解析结果，阻止域名解析至回环、私网或云元数据地址。
/// 若解析结果落在 `198.18.0.0/15`（常见代理 TUN Fake-IP 段）仅在域名路径放行，字面量地址仍由 `validate_pricing_source_url` 严格拦截。
pub async fn validate_public_https_dns(raw: &str) -> Result<String> {
    let validated = validate_pricing_source_url(raw)?;
    let parsed = url::Url::parse(&validated)
        .map_err(|_| Error::Config("target URL must be a valid URL".into()))?;
    let Some(host) = parsed.host_str() else {
        return Err(Error::Config("target URL must include a host".into()));
    };
    let host_unbracketed = host.trim_matches(|c| c == '[' || c == ']');
    if host_unbracketed.parse::<std::net::IpAddr>().is_ok() {
        return Ok(validated);
    }
    let port = parsed.port_or_known_default().unwrap_or(443);
    let lookup = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::lookup_host((host_unbracketed, port)),
    )
    .await;
    if let Ok(Ok(addrs)) = lookup {
        for addr in addrs {
            if is_forbidden_dns_ip(addr.ip()) {
                return Err(Error::Config(format!(
                    "target host {host_unbracketed} resolved to forbidden IP address"
                )));
            }
        }
    }
    Ok(validated)
}

fn is_forbidden_dns_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            let is_cgnat = a == 100 && (64..=127).contains(&b);
            let is_reserved = a >= 240;
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || is_cgnat
                || is_reserved
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_dns_ip(std::net::IpAddr::V4(mapped));
            }
            is_forbidden_ip(std::net::IpAddr::V6(v6))
        }
    }
}

fn is_forbidden_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            let [a, b, _, _] = v4.octets();
            let is_cgnat = a == 100 && (64..=127).contains(&b);
            let is_benchmark = a == 198 && (18..=19).contains(&b);
            let is_reserved = a >= 240;
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || is_cgnat
                || is_benchmark
                || is_reserved
        }
        std::net::IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_forbidden_ip(std::net::IpAddr::V4(mapped));
            }
            let segs = v6.segments();
            let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_multicast()
                || is_doc
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pricing_source_url_rejects_http_and_private_targets() {
        let mut s = ExternalUsageSettings::default();
        assert!(s.clone().validate_and_normalize().is_ok());
        for bad in [
            "http://models.dev/api.json",
            "https://localhost/api.json",
            "https://localhost./api.json",
            "https://foo.local./api.json",
            "https://foo.internal/api.json",
            "https://user:pass@models.dev/api.json",
            "https://127.0.0.1/api.json",
            "https://[::ffff:127.0.0.1]/api.json",
            "https://[::ffff:169.254.169.254]/latest/meta-data",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/api.json",
            "https://192.168.1.1/api.json",
        ] {
            s.pricing_source_url = bad.into();
            assert!(
                s.clone().validate_and_normalize().is_err(),
                "should reject {bad}"
            );
        }
    }
    #[test]
    fn dns_ip_filter_allows_tun_fake_ip_but_blocks_private_and_loopback() {
        assert!(!is_forbidden_dns_ip("198.18.0.10".parse().unwrap()));
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "240.0.0.1",
            "::1",
            "::ffff:127.0.0.1",
            "::ffff:169.254.169.254",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
        ] {
            assert!(
                is_forbidden_dns_ip(bad.parse().unwrap()),
                "should block DNS IP {bad}"
            );
        }
        assert!(is_forbidden_ip("198.18.0.10".parse().unwrap()));
    }
}
