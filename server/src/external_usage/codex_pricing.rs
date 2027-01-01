//! Codex 速度档位与长上下文阶梯定价标签（对齐 CC Switch `codex_pricing.rs`）。
//!
//! 规则：
//! - 支持分档模型：`gpt-6.3-astra`、`gpt-6.2-astra`、`gpt-6.2-sol`、
//!   `gpt-6.1-sol`、`gpt-6.1-terra`、`gpt-6-astra`、`gpt-6-sol`、`gpt-6-luna`；
//! - `Fast`（`priority` / `fast`）：整笔 ×2；
//! - `Ultrafast`：`gpt-6.2-astra` / `gpt-6.2-sol` 在太平洋时间 2027-03-01 前 ×3，
//!   之后及 `gpt-6.1-sol` / `gpt-6-astra` 一律 ×6；
//! - `>272K` 长上下文（总输入 = fresh + cache_read + cache_write > 272,000）：
//!   input/cache_read/cache_write ×2，output ×1.5；Fast/Ultrafast 叠加其上。

use crate::external_usage::normalize::pricing_candidates;

pub const LONG_CONTEXT_THRESHOLD: i64 = 272_000;

/// 太平洋时间 2027-03-01 00:00:00（UTC 2027-03-01 08:00:00）毫秒时间戳。
pub const ULTRAFAST_PROMO_ENDS_AT_MS: i64 = 1_803_888_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SpeedTier {
    #[default]
    Standard,
    Fast,
    Ultrafast,
}

impl SpeedTier {
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
            Some("priority" | "fast") => Self::Fast,
            Some("ultrafast") => Self::Ultrafast,
            _ => Self::Standard,
        }
    }

    pub fn as_db_str(self) -> Option<&'static str> {
        match self {
            Self::Standard => None,
            Self::Fast => Some("fast"),
            Self::Ultrafast => Some("ultrafast"),
        }
    }
}

fn canonical_codex_model(model: &str) -> Option<&'static str> {
    const TIERED_MODELS: &[&str] = &[
        "gpt-6.3-astra",
        "gpt-6.2-astra",
        "gpt-6.2-sol",
        "gpt-6.1-sol",
        "gpt-6.1-terra",
        "gpt-6-astra",
        "gpt-6-sol",
        "gpt-6-luna",
    ];
    let normalized = model.trim().to_ascii_lowercase();
    for candidate in pricing_candidates(&normalized) {
        if let Some(found) = TIERED_MODELS.iter().find(|&&m| m == candidate) {
            return Some(*found);
        }
    }
    None
}

pub fn supports_tiers(model: &str) -> bool {
    canonical_codex_model(model).is_some()
}

fn ultrafast_rate(model: &str, started_at_ms: i64) -> Option<u32> {
    match canonical_codex_model(model)? {
        "gpt-6.2-astra" | "gpt-6.2-sol" if started_at_ms < ULTRAFAST_PROMO_ENDS_AT_MS => Some(3),
        "gpt-6.2-astra" | "gpt-6.2-sol" | "gpt-6.1-sol" | "gpt-6-astra" => Some(6),
        _ => None,
    }
}

fn speed_rate(model: &str, speed: SpeedTier, started_at_ms: i64) -> u32 {
    match speed {
        SpeedTier::Fast if supports_tiers(model) => 2,
        SpeedTier::Ultrafast => ultrafast_rate(model, started_at_ms).unwrap_or(1),
        _ => 1,
    }
}

/// 生成存进 `external_usage_logs.pricing_tier` 与小时桶主键的档位标签。
pub fn compute_pricing_tier(
    source: &str,
    model: &str,
    speed: SpeedTier,
    started_at_ms: i64,
    total_input_tokens: i64,
) -> Option<&'static str> {
    if source != "codex" || !supports_tiers(model) {
        return None;
    }
    let long_context = total_input_tokens > LONG_CONTEXT_THRESHOLD;
    match (speed_rate(model, speed, started_at_ms), long_context) {
        (2, false) => Some("fast"),
        (2, true) => Some("fast,long_context"),
        (3, false) => Some("ultrafast_x3"),
        (3, true) => Some("ultrafast_x3,long_context"),
        (6, false) => Some("ultrafast_x6"),
        (6, true) => Some("ultrafast_x6,long_context"),
        (_, true) => Some("long_context"),
        (_, false) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn computes_codex_speed_and_long_context_pricing_tiers() {
        let before_promo = ULTRAFAST_PROMO_ENDS_AT_MS - 1_000;
        let after_promo = ULTRAFAST_PROMO_ENDS_AT_MS;
        let over = LONG_CONTEXT_THRESHOLD + 1;

        assert_eq!(
            compute_pricing_tier("codex", "gpt-6.3-astra", SpeedTier::Fast, before_promo, 100),
            Some("fast")
        );
        assert_eq!(
            compute_pricing_tier(
                "codex",
                "gpt-6.2-astra",
                SpeedTier::Ultrafast,
                before_promo,
                100
            ),
            Some("ultrafast_x3")
        );
        assert_eq!(
            compute_pricing_tier(
                "codex",
                "gpt-6.2-astra",
                SpeedTier::Ultrafast,
                after_promo,
                over
            ),
            Some("ultrafast_x6,long_context")
        );
        assert_eq!(
            compute_pricing_tier(
                "codex",
                "gpt-6-luna",
                SpeedTier::Ultrafast,
                before_promo,
                100
            ),
            None
        );
        assert_eq!(
            compute_pricing_tier("codex", "gpt-6-luna", SpeedTier::Fast, before_promo, over),
            Some("fast,long_context")
        );
        assert_eq!(
            compute_pricing_tier(
                "claude_code",
                "gpt-6.3-astra",
                SpeedTier::Fast,
                before_promo,
                over
            ),
            None
        );
    }
}
