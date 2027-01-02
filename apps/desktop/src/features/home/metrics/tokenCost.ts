/**
 * 计价相关的纯函数、全局币种偏好与参考汇率规则。
 *
 * 默认币种跟随界面语言（中文 CNY、其它语言 USD），同时支持在界面手动切换
 * **人民币 (CNY ¥)** 与 **美元 (USD $)**。某模型只填写了其中一种币种时，
 * 按当前生效汇率（默认自动每日获取，可改为手动固定，兜底 **1 USD = 6.7 CNY**）
 * 实时折算，避免切换币种后已定价模型突然变成「未定价」。
 */
import type { CurrencyPricing, ModelTokenPricing, TokenPrice } from "../../../shared/api";
import type { Locale } from "../../../i18n/runtime";

/** 支持的展示与计价币种。 */
export type Currency = "CNY" | "USD";

/** 汇率来源模式：自动每日获取或手动固定。 */
export type ExchangeRateMode = "auto" | "manual";

/** 汇率配置快照（字段缺席表示尚未设置）。 */
export type ExchangeRatePrefs = {
  exchangeRateMode?: ExchangeRateMode | null;
  manualUsdToCnyRate?: number | null;
  autoUsdToCnyRate?: number | null;
  exchangeRateFetchedAtMs?: number | null;
  exchangeRateSource?: string | null;
};

/** 生效汇率的来源说明。 */
export type ExchangeRateOrigin = "auto" | "manual" | "default";

/** 默认兜底参考汇率：1 美元 = 6.7 人民币。 */
export const USD_TO_CNY_RATE = 6.7;

/** 自动汇率刷新周期：12 小时。 */
export const AUTO_EXCHANGE_RATE_MAX_AGE_MS = 12 * 60 * 60 * 1000;

/** 允许设置的汇率合法边界。 */
export const MIN_USD_TO_CNY_RATE = 0.1;
export const MAX_USD_TO_CNY_RATE = 100;

const CURRENCY_SYMBOLS: Record<Currency, string> = {
  CNY: "¥",
  USD: "$",
};

const TOKENS_PER_UNIT = 1_000_000;

/** 全局当前生效的折算汇率，由 `uiPreferences` 在读取与保存时同步更新。 */
let activeUsdToCnyRate = USD_TO_CNY_RATE;

export function isValidUsdToCnyRate(value: unknown): value is number {
  return (
    typeof value === "number"
    && Number.isFinite(value)
    && value >= MIN_USD_TO_CNY_RATE
    && value <= MAX_USD_TO_CNY_RATE
  );
}

export function resolveExchangeRateMode(prefs?: ExchangeRatePrefs | null): ExchangeRateMode {
  return prefs?.exchangeRateMode === "manual" ? "manual" : "auto";
}

export function resolveEffectiveUsdToCnyRate(prefs?: ExchangeRatePrefs | null): {
  rate: number;
  origin: ExchangeRateOrigin;
} {
  const mode = resolveExchangeRateMode(prefs);
  const auto = isValidUsdToCnyRate(prefs?.autoUsdToCnyRate) ? prefs.autoUsdToCnyRate : null;
  const manual = isValidUsdToCnyRate(prefs?.manualUsdToCnyRate) ? prefs.manualUsdToCnyRate : null;
  if (mode === "auto") {
    if (auto !== null) return { rate: auto, origin: "auto" };
    if (manual !== null) return { rate: manual, origin: "manual" };
    return { rate: USD_TO_CNY_RATE, origin: "default" };
  }
  if (manual !== null) return { rate: manual, origin: "manual" };
  return { rate: USD_TO_CNY_RATE, origin: "default" };
}

export function shouldRefreshExchangeRate(
  prefs?: ExchangeRatePrefs | null,
  nowMs: number = Date.now(),
): boolean {
  if (resolveExchangeRateMode(prefs) !== "auto") return false;
  const fetchedAt = prefs?.exchangeRateFetchedAtMs;
  if (typeof fetchedAt !== "number" || !Number.isFinite(fetchedAt) || fetchedAt <= 0) {
    return true;
  }
  if (!isValidUsdToCnyRate(prefs?.autoUsdToCnyRate)) return true;
  return nowMs - fetchedAt >= AUTO_EXCHANGE_RATE_MAX_AGE_MS;
}

export function setActiveUsdToCnyRate(rate: number) {
  activeUsdToCnyRate = isValidUsdToCnyRate(rate) ? rate : USD_TO_CNY_RATE;
}

export function getActiveUsdToCnyRate(): number {
  return activeUsdToCnyRate;
}

/** 格式化汇率显示：最多保留 4 位小数，自动去掉多余尾零（至少保留 2 位可选）。 */
export function formatExchangeRate(rate: number, minDecimals = 0): string {
  if (!isValidUsdToCnyRate(rate)) return String(USD_TO_CNY_RATE);
  const fixed = rate.toFixed(4).replace(/0+$/, "").replace(/\.$/, "");
  if (minDecimals <= 0) return fixed;
  const [intPart, fracPart = ""] = fixed.split(".");
  return fracPart.length >= minDecimals
    ? fixed
    : `${intPart}.${fracPart.padEnd(minDecimals, "0")}`;
}

/**
 * 解析当前生效币种：用户显式选择优先，未选择时跟随界面语言。
 */
export function currencyOf(locale: Locale, preferred?: Currency | null): Currency {
  if (preferred === "CNY" || preferred === "USD") return preferred;
  return locale === "zh-CN" ? "CNY" : "USD";
}

export function currencySymbol(currency: Currency) {
  return CURRENCY_SYMBOLS[currency];
}

/** 将单价四舍五入到指定小数位（默认 3 位，去掉多余尾零）。 */
export function roundPrice(value: number, decimals = 3): number {
  if (!Number.isFinite(value)) return 0;
  return Number(value.toFixed(decimals));
}

function convertPrice(price: TokenPrice, factor: number): TokenPrice {
  return {
    input_per_million: price.input_per_million * factor,
    output_per_million: price.output_per_million * factor,
    cache_read_per_million: price.cache_read_per_million * factor,
    cache_write_per_million: (price.cache_write_per_million ?? 0) * factor,
  };
}

function convertBook(book: CurrencyPricing, factor: number): CurrencyPricing {
  return {
    fixed: convertPrice(book.fixed, factor),
    peak: convertPrice(book.peak, factor),
    off_peak: convertPrice(book.off_peak, factor),
  };
}

/**
 * 取某个币种下的整套价格：
 * - 若该币种有独立配置，直接返回；
 * - 若仅配置了另一币种，按当前生效汇率折算返回；
 * - 均未配置则返回 `null`。
 */
export function pricingFor(
  pricing: ModelTokenPricing,
  currency: Currency,
  allowConvert = true,
  rateOverride?: number,
): CurrencyPricing | null {
  const direct = currency === "CNY" ? pricing.cny : pricing.usd;
  if (direct) return direct;
  if (!allowConvert) return null;
  const fallback = currency === "CNY" ? pricing.usd : pricing.cny;
  if (!fallback) return null;
  const rate = isValidUsdToCnyRate(rateOverride) ? rateOverride : activeUsdToCnyRate;
  return convertBook(fallback, currency === "CNY" ? rate : 1 / rate);
}

/** 判断当前币种的价格是否为参考汇率折算值。 */
export function isConvertedPricing(pricing: ModelTokenPricing, currency: Currency): boolean {
  const direct = currency === "CNY" ? pricing.cny : pricing.usd;
  const fallback = currency === "CNY" ? pricing.usd : pricing.cny;
  return !direct && Boolean(fallback);
}

/** 按「每百万 token 的单价」换算一批 token 的费用。 */
export function priceTokens(tokens: number, pricePerMillion: number) {
  return (tokens / TOKENS_PER_UNIT) * pricePerMillion;
}

export function formatMoney(value: number, currency: Currency) {
  return `${currencySymbol(currency)}${value.toFixed(2)}`;
}

/**
 * 不足一分钱的用量按「<0.01」显示，区分「极小正消费」与「0 元」。
 */
export function formatCost(value: number, currency: Currency) {
  if (value > 0 && value < 0.01) return `<${formatMoney(0.01, currency)}`;
  return formatMoney(value, currency);
}

/** 格式化单价（精确到小数点后 3 位，去掉多余尾零）。 */
export function formatPrice(value: number) {
  return String(roundPrice(value));
}
