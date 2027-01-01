//! 外部 Agent 模型名称归一化、BYOK 哈希反解与 Token 语义转换。

use std::collections::BTreeMap;

use chrono::DateTime;

/// 将原始模型标识反解为真实可读模型名：
/// - 剥离 `[1m]` 后缀与空白；
/// - 若为 BYOK 签发的 16 位十六进制 `model_hash` 或 `claude-<hash>` / `<slug>--<hash>`，
///   通过本地 `model_configs` 映射回真实 `model_id`。
pub fn resolve_model_name(raw: &str, hash_map: &BTreeMap<String, String>) -> String {
    let trimmed = raw.trim();
    let no_1m = trimmed.strip_suffix("[1m]").unwrap_or(trimmed).trim();
    if no_1m.is_empty() {
        return "unknown".into();
    }
    let lower = no_1m.to_ascii_lowercase();
    if let Some(real) = hash_map.get(&lower) {
        return real.clone();
    }
    if let Some(rest) = lower.strip_prefix("claude-") {
        if let Some(real) = hash_map.get(rest) {
            return real.clone();
        }
        if let Some(suffix) = extract_hash_suffix(rest) {
            if let Some(real) = hash_map.get(&suffix.to_ascii_lowercase()) {
                return real.clone();
            }
        }
    }
    if let Some(suffix) = extract_hash_suffix(&lower) {
        if let Some(real) = hash_map.get(&suffix.to_ascii_lowercase()) {
            return real.clone();
        }
    }
    no_1m.to_owned()
}

fn extract_hash_suffix(value: &str) -> Option<&str> {
    let (prefix, suffix) = value.trim().rsplit_once("--")?;
    if prefix.is_empty() || suffix.is_empty() || suffix.chars().any(char::is_whitespace) {
        return None;
    }
    Some(suffix)
}

/// 将不同上游协议的 `input_tokens` 统一归一化为净新增输入（不含缓存读/写）。
///
/// - `0` = Anthropic / OpenCode 净输入（不含缓存）；
/// - `1` = OpenAI / Codex / ZCode / WorkBuddy（`input` 已包含缓存）；
/// - `2` = 已归一化净输入（如 Antigravity）。
pub fn normalize_fresh_input(
    semantics: i64,
    input_tokens: i64,
    cache_read_tokens: i64,
    cache_write_tokens: i64,
) -> i64 {
    let input = input_tokens.max(0);
    let read = cache_read_tokens.max(0);
    let write = cache_write_tokens.max(0);
    match semantics {
        1 => input.saturating_sub(read.saturating_add(write)).max(0),
        _ => input,
    }
}

/// 识别免费渠道模型后缀（与前端 `pricingMatcher.ts::isFreeModelId` 保持一致）：
/// 支持 `-free` / `_free` / `:free` 与 `<数字>free`（如 `hy4free`）。
pub fn is_free_model_id(raw: &str) -> bool {
    let trimmed = raw.trim();
    let clean = trimmed
        .strip_suffix("[1m]")
        .unwrap_or(trimmed)
        .trim()
        .to_ascii_lowercase();
    let Some(prefix) = clean.strip_suffix("free") else {
        return false;
    };
    prefix
        .as_bytes()
        .last()
        .is_some_and(|b| matches!(b, b'-' | b'_' | b':' | b'0'..=b'9'))
}

/// 匹配已保存的定价规则键（与前端 `pricingMatcher.ts` 保持同一瀑布规则）。
///
/// 顺序：精确小写 → 剥命名空间前缀（`:`/`/`）→ 剥日期/思考档位/tiered 后缀。
pub fn match_pricing_key<'a>(
    model_id: &str,
    keys: impl IntoIterator<Item = &'a str>,
) -> Option<String> {
    let normalized = model_id.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return None;
    }
    let key_map: BTreeMap<String, &str> = keys
        .into_iter()
        .map(|k| (k.trim().to_ascii_lowercase(), k))
        .collect();
    for candidate in pricing_candidates(&normalized) {
        if let Some(actual) = key_map.get(&candidate) {
            return Some((*actual).to_owned());
        }
    }
    None
}

pub fn pricing_candidates(normalized: &str) -> Vec<String> {
    let mut out = Vec::new();
    let push = |out: &mut Vec<String>, value: &str| {
        let v = value.trim();
        if !v.is_empty() && !out.iter().any(|x| x == v) {
            out.push(v.to_owned());
        }
    };
    let clean = normalized.strip_suffix("[1m]").unwrap_or(normalized).trim();
    push(&mut out, clean);
    let stripped_ns = clean
        .rsplit_once(':')
        .map(|(_, rest)| rest)
        .or_else(|| clean.rsplit_once('/').map(|(_, rest)| rest))
        .unwrap_or(clean);
    push(&mut out, stripped_ns);

    let seed_list = [clean.to_owned(), stripped_ns.to_owned()];
    for base in seed_list {
        let mut current = base;
        for _ in 0..4 {
            let next = strip_known_suffix(&current);
            if next == current {
                break;
            }
            push(&mut out, &next);
            current = next;
        }
    }

    // 变体归一化：
    // - Antigravity 历史版本省略世代号或内部标记的精确别名；
    // - Claude 版本点号/连字符互换（claude-sonnet-4.5 <-> claude-sonnet-4-5）；
    // - 火山等横杠版本号转为点号（glm-5-4-261123 -> glm-5.4）。
    let snapshot = out.clone();
    for item in snapshot {
        if let Some(alias) = exact_model_alias(&item) {
            push(&mut out, alias);
        }
        if let Some(alt) = swap_claude_version_sep(&item) {
            push(&mut out, &alt);
        }
        if let Some(dot) = normalize_dash_minor_version(&item) {
            push(&mut out, &dot);
        }
    }
    out
}

fn exact_model_alias(value: &str) -> Option<&'static str> {
    match value {
        "gemini-hydrogen" => Some("gemini-4-hydrogen"),
        "gemini-neon" => Some("gemini-4-neon"),
        "gemini-3.8-flash-n" => Some("gemini-3.8-flash"),
        _ => None,
    }
}

fn swap_claude_version_sep(value: &str) -> Option<String> {
    if !value.starts_with("claude-") {
        return None;
    }
    let bytes = value.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b'.' && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            let mut next = value.to_owned();
            next.replace_range(i..=i, "-");
            return Some(next);
        }
        if bytes[i] == b'-' && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            let mut next = value.to_owned();
            next.replace_range(i..=i, ".");
            return Some(next);
        }
    }
    None
}

fn normalize_dash_minor_version(value: &str) -> Option<String> {
    // 匹配尾部形如 `<prefix>-<digit>-<digit>(-<6位日期>)?`，例如 `glm-5-4-261123` -> `glm-5.4`
    // 仅在确认尾部 `-` 及后续字节全为 ASCII 数字后才按字节索引切片，避免多字节 UTF-8 Panic。
    let raw = value.as_bytes();
    let trimmed = if raw.len() > 7
        && raw[raw.len() - 7] == b'-'
        && raw[raw.len() - 6..].iter().all(|b| b.is_ascii_digit())
    {
        &value[..raw.len() - 7]
    } else {
        value
    };
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 5
        && bytes[bytes.len() - 1].is_ascii_digit()
        && bytes[bytes.len() - 2] == b'-'
        && bytes[bytes.len() - 3].is_ascii_digit()
        && bytes[bytes.len() - 4] == b'-'
    {
        let mut s = trimmed.to_owned();
        s.replace_range(bytes.len() - 2..=bytes.len() - 2, ".");
        return Some(s);
    }
    None
}

fn strip_known_suffix(value: &str) -> String {
    let raw = value.as_bytes();
    // 8 / 6 / 4 位日期后缀，如 -20250929 / -261123 / -1017
    for len in [9usize, 7usize, 5usize] {
        if raw.len() > len
            && raw[raw.len() - len] == b'-'
            && raw[raw.len() - len + 1..]
                .iter()
                .all(|b| b.is_ascii_digit())
        {
            return value[..raw.len() - len].to_owned();
        }
    }
    for suffix in [
        "-sg",
        "-us",
        "-eu",
        "-trial",
        "-persistent",
        "-ultra",
        "-xhigh",
        "-high",
        "-medium",
        "-low",
        "-minimal",
        "-max",
        "-tiered",
        "-fast",
        "-thinking",
        "-preview",
    ] {
        if let Some(head) = value.strip_suffix(suffix) {
            if !head.is_empty() {
                return head.to_owned();
            }
        }
    }
    value.to_owned()
}

/// 将 ISO-8601 字符串或秒/毫秒/微秒/纳秒数字统一解析为毫秒时间戳。
pub fn parse_timestamp_ms(value: &serde_json::Value) -> Option<i64> {
    let normalize_epoch = |n: i64| -> Option<i64> {
        let abs = n.unsigned_abs();
        if abs >= 100_000_000_000_000_000 {
            Some(n / 1_000_000)
        } else if abs >= 100_000_000_000_000 {
            Some(n / 1_000)
        } else if abs >= 10_000_000_000 {
            Some(n)
        } else {
            n.checked_mul(1000)
        }
    };
    if let Some(n) = value.as_i64() {
        return normalize_epoch(n);
    }
    if let Some(n) = value.as_f64() {
        if !n.is_finite() {
            return None;
        }
        let abs = n.abs();
        if abs >= 100_000_000_000_000_000.0 {
            return Some((n / 1_000_000.0) as i64);
        } else if abs >= 100_000_000_000_000.0 {
            return Some((n / 1_000.0) as i64);
        } else if abs >= 10_000_000_000.0 {
            return Some(n as i64);
        } else {
            let ms = n * 1000.0;
            return ms.is_finite().then_some(ms as i64);
        }
    }
    let text = value.as_str()?.trim();
    if let Ok(dt) = DateTime::parse_from_rfc3339(text) {
        return Some(dt.timestamp_millis());
    }
    if let Ok(n) = text.parse::<i64>() {
        return normalize_epoch(n);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_byok_hashes_and_strips_1m_suffix() {
        let mut map = BTreeMap::new();
        map.insert(
            "a1b2c3d4e5f60718".to_owned(),
            "deepseek-v4.1-flash".to_owned(),
        );
        assert_eq!(
            resolve_model_name("a1b2c3d4e5f60718", &map),
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            resolve_model_name("claude-a1b2c3d4e5f60718[1m]", &map),
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            resolve_model_name("minimax--a1b2c3d4e5f60718", &map),
            "deepseek-v4.1-flash"
        );
        assert_eq!(
            resolve_model_name("claude-sonnet-4[1m]", &map),
            "claude-sonnet-4"
        );
        assert_eq!(resolve_model_name("   ", &map), "unknown");
    }

    #[test]
    fn normalizes_fresh_input_by_token_semantics() {
        assert_eq!(normalize_fresh_input(0, 269, 15_744, 100), 269);
        assert_eq!(normalize_fresh_input(1, 33_851, 13_056, 0), 20_795);
        assert_eq!(normalize_fresh_input(1, 100, 150, 0), 0);
        assert_eq!(normalize_fresh_input(2, 2_536, 293_000, 0), 2_536);
    }

    #[test]
    fn matches_pricing_key_via_namespace_and_suffix_waterfall() {
        let keys = ["claude-sonnet-4", "deepseek-v4.1-flash", "gpt-6-luna"];
        assert_eq!(
            match_pricing_key("global:deepseek-v4.1-flash-high", keys),
            Some("deepseek-v4.1-flash".into())
        );
        assert_eq!(
            match_pricing_key("anthropic/claude-sonnet-4-20250929-thinking", keys),
            Some("claude-sonnet-4".into())
        );
        assert_eq!(
            match_pricing_key("global:deepseek-v4.1-flash-sg", keys),
            Some("deepseek-v4.1-flash".into())
        );
        assert_eq!(
            match_pricing_key("claude-sonnet-4.5", ["claude-sonnet-4-5"]),
            Some("claude-sonnet-4-5".into())
        );
        assert_eq!(
            match_pricing_key("glm-5-4-261123", ["glm-5.4"]),
            Some("glm-5.4".into())
        );
        assert_eq!(
            match_pricing_key("gemini-hydrogen", ["gemini-4-hydrogen"]),
            Some("gemini-4-hydrogen".into())
        );
        assert_eq!(
            match_pricing_key("gemini-neon", ["gemini-4-neon"]),
            Some("gemini-4-neon".into())
        );
        assert_eq!(
            match_pricing_key("gemini-4-argon-trial", ["gemini-4-argon"]),
            Some("gemini-4-argon".into())
        );
        assert_eq!(
            match_pricing_key("gemini-3.8-flash-n", ["gemini-3.8-flash"]),
            Some("gemini-3.8-flash".into())
        );
        assert_eq!(match_pricing_key("unknown-custom-model", keys), None);
    }

    #[test]
    fn detects_free_model_suffixes_without_false_positives() {
        assert!(is_free_model_id("deepseek-v4-flash-free"));
        assert!(is_free_model_id("hy4free"));
        assert!(is_free_model_id("mimo-v2-omni-free"));
        assert!(is_free_model_id("minimax-m2.5-free[1m]"));
        assert!(is_free_model_id("model:free"));
        assert!(!is_free_model_id("freedom"));
        assert!(!is_free_model_id("deepseek-v4-flash"));
    }

    #[test]
    fn handles_multibyte_utf8_and_subsecond_timestamps_without_panic() {
        assert_eq!(strip_known_suffix("中文模型-202611"), "中文模型");
        assert_eq!(strip_known_suffix("模型-1234"), "模型");
        assert_eq!(strip_known_suffix("测试模型-abc"), "测试模型-abc");
        assert_eq!(
            normalize_dash_minor_version("中文-5-4-261123"),
            Some("中文-5.4".into())
        );
        assert_eq!(normalize_dash_minor_version("纯中文模型名称"), None);

        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1_700_000_000_i64)),
            Some(1_700_000_000_000)
        );
        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1_700_000_000_123_i64)),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1_700_000_000_123_456_i64)),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1_700_000_000_123_456_789_i64)),
            Some(1_700_000_000_123)
        );
        assert_eq!(
            parse_timestamp_ms(&serde_json::json!(1_700_000_000.5_f64)),
            Some(1_700_000_000_500)
        );
    }
}
