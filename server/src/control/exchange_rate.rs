//! 美元兑人民币（USD -> CNY）参考汇率拉取接口。
//!
//! 依次尝试主源 `open.er-api.com` 与备用源 `floatrates.com`，仅用于单币种模型的
//! 实时折算显示；失败时不修改数据库，由前端回退至上次缓存或手动兜底值。

use std::time::Duration;

use axum::{extract::State, Json};
use serde::Serialize;
use serde_json::Value;

use crate::{store::now_ms, Error, Result};

use super::ControlService;

const OPEN_ER_API_URL: &str = "https://open.er-api.com/v6/latest/USD";
const FLOATRATES_URL: &str = "https://www.floatrates.com/daily/usd.json";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);
const MAX_BODY_BYTES: usize = 512 * 1024;

#[derive(Clone, Debug, Serialize)]
pub struct FetchedExchangeRate {
    /// 1 USD 折合多少 CNY（保留 4 位小数）。
    pub rate: f64,
    /// 拉取成功的毫秒时间戳。
    pub fetched_at_ms: i64,
    /// 实际命中的数据源标识。
    pub source: String,
}

struct RateSource {
    name: &'static str,
    url: &'static str,
    parse: fn(&str) -> Option<f64>,
}

/// 校验汇率位于合理区间（1 ~ 20 CNY/USD），防止第三方响应异常污染计价。
fn sanitize_cny_rate(raw: f64) -> Option<f64> {
    if !raw.is_finite() || !(1.0..=20.0).contains(&raw) {
        return None;
    }
    Some((raw * 10_000.0).round() / 10_000.0)
}

/// 解析 open.er-api.com：`{"result":"success","rates":{"CNY":6.73,...}}`
fn parse_open_er_api(body: &str) -> Option<f64> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    if parsed.get("result").and_then(Value::as_str) != Some("success") {
        return None;
    }
    let raw = parsed.get("rates")?.get("CNY")?.as_f64()?;
    sanitize_cny_rate(raw)
}

/// 解析 floatrates.com：`{"cny":{"rate":6.73,...},...}`
fn parse_floatrates(body: &str) -> Option<f64> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    let raw = parsed.get("cny")?.get("rate")?.as_f64()?;
    sanitize_cny_rate(raw)
}

async fn fetch_source(client: &reqwest::Client, source: &RateSource) -> Result<f64> {
    let response = client
        .get(source.url)
        .header(reqwest::header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|error| Error::Provider(format!("请求 {} 失败：{error}", source.name)))?;
    if !response.status().is_success() {
        return Err(Error::Provider(format!(
            "请求 {} 返回异常状态：HTTP {}",
            source.name,
            response.status().as_u16()
        )));
    }
    if response
        .content_length()
        .is_some_and(|len| len > MAX_BODY_BYTES as u64)
    {
        return Err(Error::Provider(format!(
            "汇率源 {} 响应体超出大小限制",
            source.name
        )));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| Error::Provider(format!("读取 {} 响应失败：{error}", source.name)))?;
    if bytes.len() > MAX_BODY_BYTES {
        return Err(Error::Provider(format!(
            "汇率源 {} 响应体超出大小限制",
            source.name
        )));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| Error::Provider(format!("汇率源 {} 响应编码无效", source.name)))?;
    (source.parse)(text)
        .ok_or_else(|| Error::Provider(format!("汇率源 {} 未返回有效的 CNY 汇率", source.name)))
}

pub async fn fetch(State(service): State<ControlService>) -> Result<Json<FetchedExchangeRate>> {
    let client = crate::network::client_builder(&service.store)
        .await?
        .redirect(reqwest::redirect::Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .build()
        .map_err(|error| Error::Provider(format!("创建汇率请求客户端失败：{error}")))?;

    let sources = [
        RateSource {
            name: "open.er-api.com",
            url: OPEN_ER_API_URL,
            parse: parse_open_er_api,
        },
        RateSource {
            name: "floatrates.com",
            url: FLOATRATES_URL,
            parse: parse_floatrates,
        },
    ];

    let mut errors = Vec::new();
    for source in &sources {
        match fetch_source(&client, source).await {
            Ok(rate) => {
                return Ok(Json(FetchedExchangeRate {
                    rate,
                    fetched_at_ms: now_ms(),
                    source: source.name.to_owned(),
                }));
            }
            Err(error) => {
                tracing::warn!(source = source.name, %error, "汇率拉取失败，尝试备用源");
                errors.push(error.to_string());
            }
        }
    }

    Err(Error::Provider(format!(
        "无法获取实时汇率，请检查网络或代理设置后重试（{}）",
        errors.join("；")
    )))
}
