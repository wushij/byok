import {
  api,
  type CurrencyPricing,
  type LlmCall,
  type ModelTokenPricing,
  type OverviewTokenUsageBucket,
  type PeakSchedule,
  type PeakTimeWindow,
  type TokenPrice,
  type TokenPricingSettings,
} from "../../../shared/api";
import { callInputTokens, type CallInputFields } from "../../calls/callMetrics";
import {
  FREE_ZERO_PRICING_RULE,
  isFreeModelId,
  matchPricingRule,
  pricingCandidateKeys,
} from "../../settings/pricing/pricingMatcher";
import { priceTokens, pricingFor, type Currency } from "./tokenCost";

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const CHUNK_HOURS = 1320;
const MAX_LOOKBACK_DAYS = 660;
const MINUTES_PER_DAY = 24 * 60;

/** 峰谷规则统一采用中国标准时间东八区（UTC+8，无夏令时），避免随本机系统时区漂移。 */
export const CHINA_TIMEZONE_OFFSET_MS = 8 * HOUR_MS;
export const MAX_PEAK_WINDOWS = 12;

/** Codex 长上下文阶梯阈值（总输入 = fresh + cache_read + cache_write > 272,000）。 */
export const CODEX_LONG_CONTEXT_THRESHOLD = 272_000;
/** GPT-6.2 Ultrafast 3× 促销截止时间（太平洋时间 2027-03-01 00:00:00）。 */
export const CODEX_ULTRAFAST_PROMO_ENDS_AT_MS = 1_803_888_000_000;
/** Anthropic 1 小时缓存写入相对于 5 分钟写入单价的倍率（2.0 / 1.25 = 1.6）。 */
export const ANTHROPIC_CACHE_WRITE_1H_MULTIPLIER = 1.6;

/**
 * 2026–2027 年落在周一至周五的中国法定节假日（对齐 CC Switch `peak_pricing.rs`）：
 * 官方全天按空闲价；调休上班的周末本身就是空闲价，无需列出。
 * 2027 年依据：https://www.gov.cn/zhengce/content/202611/content_7085101.htm
 */
const CN_HOLIDAYS = new Set([
  "2026-09-25",
  "2026-10-01", "2026-10-02", "2026-10-05", "2026-10-06", "2026-10-07",
  "2027-01-01",
  "2027-02-05", "2027-02-08", "2027-02-09", "2027-02-10", "2027-02-11", "2027-02-12",
  "2027-04-05",
  "2027-05-03", "2027-05-04", "2027-05-05",
  "2027-06-09",
  "2027-09-15",
  "2027-10-01", "2027-10-04", "2027-10-05", "2027-10-06", "2027-10-07",
]);

/** 按年份分组导出内置的中国法定节假日日期（单一数据源，供设置界面直接展示）。 */
export const CHINA_HOLIDAY_GROUPS: ReadonlyArray<{ year: string; dates: readonly string[] }> = (() => {
  const byYear = new Map<string, string[]>();
  for (const date of CN_HOLIDAYS) {
    const year = date.slice(0, 4);
    const list = byYear.get(year) ?? [];
    list.push(date.slice(5));
    byYear.set(year, list);
  }
  return [...byYear.entries()].map(([year, dates]) => ({ year, dates }));
})();

export const CHINA_HOLIDAY_COUNT = CN_HOLIDAYS.size;

const CODEX_TIERED_MODELS = new Set([
  "gpt-6.3-astra",
  "gpt-6.2-astra",
  "gpt-6.2-sol",
  "gpt-6.1-sol",
  "gpt-6.1-terra",
  "gpt-6-astra",
  "gpt-6-sol",
  "gpt-6-luna",
]);

/** 判断给定毫秒时间戳在东八区（UTC+8）是否落在已收录的中国法定节假日内。 */
export function isChinaHoliday(epochMs: number): boolean {
  const china = new Date(epochMs + CHINA_TIMEZONE_OFFSET_MS);
  const y = china.getUTCFullYear();
  const m = String(china.getUTCMonth() + 1).padStart(2, "0");
  const d = String(china.getUTCDate()).padStart(2, "0");
  return CN_HOLIDAYS.has(`${y}-${m}-${d}`);
}

type TierModifiers = {
  inputFactor: number;
  outputFactor: number;
  cacheReadFactor: number;
  cacheWriteFactor: number;
  labels: string[];
};

function canonicalCodexTierModel(modelId: string): string | null {
  for (const candidate of pricingCandidateKeys(modelId)) {
    if (CODEX_TIERED_MODELS.has(candidate)) return candidate;
  }
  return null;
}

function parseTierModifiers(
  pricingTier: string | null | undefined,
  effectiveWrite1hTokens = 0,
  hasCacheWriteRate = true,
): TierModifiers {
  const tags = new Set(
    String(pricingTier ?? "")
      .split(",")
      .map((s) => s.trim().toLowerCase())
      .filter(Boolean),
  );
  let speed = 1;
  const labels: string[] = [];
  if (tags.has("ultrafast_x6")) {
    speed = 6;
    labels.push("Ultrafast ×6");
  } else if (tags.has("ultrafast_x3")) {
    speed = 3;
    labels.push("Ultrafast ×3");
  } else if (tags.has("fast")) {
    speed = 2;
    labels.push("Fast ×2");
  }
  const longCtx = tags.has("long_context");
  if (longCtx) labels.push(">272K");
  if (effectiveWrite1hTokens > 0 && hasCacheWriteRate) labels.push(t("1h 缓存 ×1.6"));
  return {
    inputFactor: (longCtx ? 2 : 1) * speed,
    outputFactor: (longCtx ? 1.5 : 1) * speed,
    cacheReadFactor: (longCtx ? 2 : 1) * speed,
    cacheWriteFactor: (longCtx ? 2 : 1) * speed,
    labels,
  };
}

function resolveCallPricingTier(
  call: Pick<LlmCall, "model_id" | "created_at_ms">
    & Partial<Pick<LlmCall, "client_source" | "fast" | "service_tier" | "pricing_tier">>,
  totalInputTokens: number,
): string | null {
  if (call.pricing_tier) return call.pricing_tier;
  if (call.client_source !== "codex") return null;
  const canonical = canonicalCodexTierModel(call.model_id);
  if (!canonical) return null;
  const rawTier = String(call.service_tier ?? "").trim().toLowerCase();
  const speed = rawTier === "ultrafast"
    ? (canonical === "gpt-6.2-astra" || canonical === "gpt-6.2-sol")
      ? (call.created_at_ms < CODEX_ULTRAFAST_PROMO_ENDS_AT_MS ? 3 : 6)
      : (canonical === "gpt-6.1-sol" || canonical === "gpt-6-astra") ? 6 : 1
    : (rawTier === "fast" || rawTier === "priority" || call.fast === true)
      ? 2
      : 1;
  const longCtx = totalInputTokens > CODEX_LONG_CONTEXT_THRESHOLD;
  const parts: string[] = [];
  if (speed === 2) parts.push("fast");
  else if (speed === 3) parts.push("ultrafast_x3");
  else if (speed === 6) parts.push("ultrafast_x6");
  if (longCtx) parts.push("long_context");
  return parts.length > 0 ? parts.join(",") : null;
}

function effectiveCacheWriteTokens(totalWrite: number, write1h: number): number {
  const safeTotal = Math.max(0, totalWrite);
  const clamped1h = Math.max(0, Math.min(safeTotal, write1h));
  return (safeTotal - clamped1h) + clamped1h * ANTHROPIC_CACHE_WRITE_1H_MULTIPLIER;
}

export const DEFAULT_PEAK_SCHEDULE: PeakSchedule = {
  weekdays: [1, 2, 3, 4, 5],
  peak_windows: [
    { start: "09:00", end: "12:00" },
    { start: "14:00", end: "18:00" },
  ],
  exclude_cn_holidays: false,
};

export type PricingPeriod = "peak" | "off_peak";
export type CostBreakdown = { input: number; output: number; cacheRead: number; cacheWrite?: number };
export type CallCostEstimate = CostBreakdown & {
  cost: number;
  period: PricingPeriod | "fixed";
  tierLabels?: string[];
};
export type ModelCostRow = {
  key: string;
  label: string;
  modelHash: string | null;
  tokens: number;
  calls: number;
  /** 仅当模型已配置当前币种单价时有值；未定价模型为 undefined。 */
  cost?: number;
  /** 该模型是否已配置当前币种单价并计入估算。 */
  priced: boolean;
};
export type PricingEstimate = CostBreakdown & {
  total: number;
  totalTokens: number;
  models: ModelCostRow[];
  hours: { bucket_start_ms: number; cost: number }[];
};

/** 解析 `HH:MM`（或 `H:MM`）为自 00:00 起的分钟数；结束时间允许到 `24:00`（1440）。 */
export function parseScheduleMinutes(raw: string, allowEndOfDay: boolean): number | null {
  const trimmed = raw.trim();
  const match = /^(\d{1,2}):(\d{2})$/.exec(trimmed);
  if (!match) return null;
  const hour = Number(match[1]);
  const minute = Number(match[2]);
  if (!Number.isInteger(hour) || !Number.isInteger(minute)) return null;
  if (allowEndOfDay && hour === 24 && minute === 0) return MINUTES_PER_DAY;
  if (hour < 0 || hour >= 24 || minute < 0 || minute >= 60) return null;
  const total = hour * 60 + minute;
  if (allowEndOfDay && total === 0) return null;
  return total;
}

export function formatScheduleMinutes(totalMinutes: number): string {
  const clamped = Math.max(0, Math.min(MINUTES_PER_DAY, Math.round(totalMinutes)));
  const hour = String(Math.floor(clamped / 60)).padStart(2, "0");
  const minute = String(clamped % 60).padStart(2, "0");
  return `${hour}:${minute}`;
}

export function clonePeakSchedule(schedule?: PeakSchedule | null): PeakSchedule {
  if (!schedule) {
    return {
      weekdays: [...DEFAULT_PEAK_SCHEDULE.weekdays],
      peak_windows: DEFAULT_PEAK_SCHEDULE.peak_windows.map((window) => ({ ...window })),
      exclude_cn_holidays: Boolean(DEFAULT_PEAK_SCHEDULE.exclude_cn_holidays),
    };
  }
  const weekdays = Array.from(
    new Set(schedule.weekdays.filter((day) => Number.isInteger(day) && day >= 1 && day <= 7)),
  ).sort((left, right) => left - right);
  const peak_windows = Array.isArray(schedule.peak_windows)
    ? schedule.peak_windows.map((window) => ({ start: String(window.start ?? ""), end: String(window.end ?? "") }))
    : [];
  return {
    weekdays,
    peak_windows,
    exclude_cn_holidays: Boolean(schedule.exclude_cn_holidays),
  };
}

/** 校验并规范化东八区高峰配置（不合法时抛出可读中文错误供表单直接反馈）。 */
export function validateAndNormalizePeakSchedule(
  schedule: PeakSchedule,
  requireWeekdaysWhenWindowsExist: boolean,
): PeakSchedule {
  const weekdays = Array.from(
    new Set(schedule.weekdays.filter((day) => Number.isInteger(day) && day >= 1 && day <= 7)),
  ).sort((left, right) => left - right);

  if (schedule.peak_windows.length > MAX_PEAK_WINDOWS) {
    throw new Error(t("高峰时间段最多配置 {count} 组", { count: MAX_PEAK_WINDOWS }));
  }
  if (requireWeekdaysWhenWindowsExist && schedule.peak_windows.length > 0 && weekdays.length === 0) {
    throw new Error(t("请至少选择一天高峰生效星期"));
  }

  const normalizedWindows: PeakTimeWindow[] = schedule.peak_windows.map((window, index) => {
    const startMin = parseScheduleMinutes(window.start, false);
    if (startMin === null) {
      throw new Error(t("第 {index} 组高峰开始时间格式无效，请使用 HH:MM（如 09:00）", { index: index + 1 }));
    }
    const endMin = parseScheduleMinutes(window.end, true);
    if (endMin === null) {
      throw new Error(t("第 {index} 组高峰结束时间格式无效，请使用 HH:MM（如 18:00 或 24:00）", { index: index + 1 }));
    }
    if (startMin === endMin) {
      throw new Error(t("第 {index} 组高峰的开始时间与结束时间不能相同", { index: index + 1 }));
    }
    return {
      start: formatScheduleMinutes(startMin),
      end: formatScheduleMinutes(endMin),
    };
  });

  return {
    weekdays,
    peak_windows: normalizedWindows,
    ...(schedule.exclude_cn_holidays ? { exclude_cn_holidays: true } : {}),
  };
}

/**
 * 按中国东八区（UTC+8）判定该时间戳属于高峰期还是低谷期。
 * 支持跨午夜窗口（例如 08:30–00:30）：跨夜部分归入触发当夜所选择的星期延续至次日零点后。
 */
export function pricingPeriodAt(epochMs: number, schedule?: PeakSchedule | null): PricingPeriod {
  const activeSchedule = schedule ?? DEFAULT_PEAK_SCHEDULE;
  if (!activeSchedule.weekdays.length || !activeSchedule.peak_windows.length) {
    return "off_peak";
  }
  if (activeSchedule.exclude_cn_holidays && isChinaHoliday(epochMs)) {
    return "off_peak";
  }

  const chinaTime = new Date(epochMs + CHINA_TIMEZONE_OFFSET_MS);
  const rawDay = chinaTime.getUTCDay();
  const weekday = rawDay === 0 ? 7 : rawDay;
  const prevWeekday = weekday === 1 ? 7 : weekday - 1;
  const minutes = chinaTime.getUTCHours() * 60 + chinaTime.getUTCMinutes();
  const daySet = new Set(activeSchedule.weekdays);

  for (const window of activeSchedule.peak_windows) {
    const startMin = parseScheduleMinutes(window.start, false);
    const endMin = parseScheduleMinutes(window.end, true);
    if (startMin === null || endMin === null || startMin === endMin) continue;

    if (startMin < endMin) {
      if (daySet.has(weekday) && minutes >= startMin && minutes < endMin) return "peak";
    } else {
      const matchesTodayEvening = daySet.has(weekday) && minutes >= startMin;
      const prevWasHoliday = Boolean(activeSchedule.exclude_cn_holidays && isChinaHoliday(epochMs - 86_400_000));
      const matchesCarriedMidnight = daySet.has(prevWeekday) && !prevWasHoliday && minutes < endMin;
      if (matchesTodayEvening || matchesCarriedMidnight) return "peak";
    }
  }
  return "off_peak";
}

export function priceAt(pricing: CurrencyPricing, epochMs: number, schedule?: PeakSchedule | null): TokenPrice {
  return pricing[pricingPeriodAt(epochMs, schedule)];
}

export function weekdayShortLabels(): Record<number, string> {
  return {
    1: t("周一"),
    2: t("周二"),
    3: t("周三"),
    4: t("周四"),
    5: t("周五"),
    6: t("周六"),
    7: t("周日"),
  };
}

export function formatWeekdaysSummary(weekdays: number[]): string {
  const normalized = Array.from(new Set(weekdays.filter((day) => day >= 1 && day <= 7))).sort((a, b) => a - b);
  if (normalized.length === 0) return t("未选择");
  if (normalized.length === 7) return t("每天");
  if (normalized.length === 5 && normalized.every((day, index) => day === index + 1)) return t("周一至周五");
  if (normalized.length === 2 && normalized[0] === 6 && normalized[1] === 7) return t("周六、周日");
  const labels = weekdayShortLabels();
  return normalized.map((day) => labels[day]).join("、");
}

/** 判断时间窗口是否为跨午夜窗口（结束时间早于开始时间）。 */
export function isCrossMidnightWindow(window: PeakTimeWindow): boolean {
  const startMin = parseScheduleMinutes(window.start, false);
  const endMin = parseScheduleMinutes(window.end, true);
  return startMin !== null && endMin !== null && startMin > endMin;
}

/** 将单个高峰时间窗口格式化为可读标签（跨午夜自动标注“次日”）。 */
export function formatPeakWindowLabel(window: PeakTimeWindow): string {
  const startMin = parseScheduleMinutes(window.start, false);
  const endMin = parseScheduleMinutes(window.end, true);
  if (startMin !== null && endMin !== null) {
    const start = formatScheduleMinutes(startMin);
    const end = formatScheduleMinutes(endMin);
    return startMin > endMin ? t("{start}–次日 {end}", { start, end }) : `${start}–${end}`;
  }
  const startRaw = window.start.trim();
  const endRaw = window.end.trim();
  return isCrossMidnightWindow(window) ? t("{start}–次日 {end}", { start: startRaw, end: endRaw }) : `${startRaw}–${endRaw}`;
}

export function formatPeakScheduleSummary(schedule?: PeakSchedule | null): string {
  const effective = clonePeakSchedule(schedule);
  if (effective.peak_windows.length === 0 || effective.weekdays.length === 0) {
    return t("未配置高峰时段（全天按低谷单价）");
  }
  const dayPart = formatWeekdaysSummary(effective.weekdays);
  const windowPart = effective.peak_windows.map(formatPeakWindowLabel).join("、");
  return `${dayPart} · ${windowPart}`;
}

/**
 * 按模型名称查找定价规则；优先级为显式规则 → 瀑布回退 → 自动免费后缀（零元）。
 */
export function lookupModelPricing(
  pricing: TokenPricingSettings,
  modelId: string,
  modelHash: string | null,
): ModelTokenPricing | null {
  const matched = matchPricingRule(pricing, modelId, modelHash)?.rule;
  if (matched) return matched;
  return isFreeModelId(modelId) ? FREE_ZERO_PRICING_RULE : null;
}

/**
 * 估算单次模型调用的费用：按多级回退规则查找定价（支持自定义高峰时段 `rule.schedule`
 * 与 `cache_write_per_million`），只配置单一币种时自动按 1 USD = 6.7 CNY 折算。
 */
export function estimateCallCost(
  call: Pick<LlmCall, "model_id" | "model_hash" | "created_at_ms" | "output_tokens">
    & CallInputFields
    & Partial<Pick<LlmCall, "client_source" | "fast" | "service_tier" | "pricing_tier" | "cache_write_1h_tokens">>,
  pricing: TokenPricingSettings,
  currency: Currency,
): CallCostEstimate | null {
  const rule = lookupModelPricing(pricing, call.model_id, call.model_hash);
  const book = rule ? pricingFor(rule, currency) : null;
  if (!rule || !book) return null;

  const period: PricingPeriod | "fixed" = rule.mode === "fixed"
    ? "fixed"
    : pricingPeriodAt(Number.isFinite(call.created_at_ms) ? call.created_at_ms : 0, rule.schedule);
  const price = period === "fixed" ? book.fixed : book[period];

  const { freshInputTokens, cacheReadTokens, totalInputTokens } = callInputTokens(call);
  const cacheWriteTokens = Math.max(0, call.cache_write_tokens ?? 0);
  const cacheWrite1hTokens = Math.min(cacheWriteTokens, Math.max(0, call.cache_write_1h_tokens ?? 0));
  const tier = resolveCallPricingTier(call, totalInputTokens);
  const mod = parseTierModifiers(tier, cacheWrite1hTokens, (price.cache_write_per_million ?? 0) > 0);
  const input = priceTokens(freshInputTokens, price.input_per_million) * mod.inputFactor;
  const output = priceTokens(Math.max(0, call.output_tokens ?? 0), price.output_per_million) * mod.outputFactor;
  const cacheRead = priceTokens(cacheReadTokens, price.cache_read_per_million) * mod.cacheReadFactor;
  const cacheWrite = priceTokens(
    effectiveCacheWriteTokens(cacheWriteTokens, cacheWrite1hTokens),
    price.cache_write_per_million ?? 0,
  ) * mod.cacheWriteFactor;
  return {
    input,
    output,
    cacheRead,
    cacheWrite,
    cost: input + output + cacheRead + cacheWrite,
    period,
    ...(mod.labels.length > 0 ? { tierLabels: mod.labels } : {}),
  };
}

/** 仅当存在按峰谷时段浮动计价的规则时，日粒度才需要回源拉取小时分桶。 */
export function hasPeakOffPeakPricing(pricing: TokenPricingSettings): boolean {
  return Object.values(pricing.models).some((rule) => rule?.mode === "peak_off_peak");
}

function inferBucketDurationMs(series: OverviewTokenUsageBucket[]): number {
  if (series.length < 2) return HOUR_MS;
  const timestamps = Array.from(new Set(series.map((bucket) => bucket.bucket_start_ms))).sort((left, right) => left - right);
  let minGap = Infinity;
  for (let index = 1; index < timestamps.length; index += 1) {
    const diff = timestamps[index] - timestamps[index - 1];
    if (diff > 0 && diff < minGap) minGap = diff;
  }
  return minGap > 0 && minGap < HOUR_MS ? minGap : HOUR_MS;
}

type CompiledPeakSchedule = {
  sig: string;
  weekdays: Set<number>;
  windows: Array<{ startMin: number; endMin: number }>;
  excludeCnHolidays: boolean;
};

function compilePeakSchedule(schedule?: PeakSchedule | null): CompiledPeakSchedule {
  const effectiveSchedule = schedule ?? DEFAULT_PEAK_SCHEDULE;
  const weekdays = new Set(effectiveSchedule.weekdays.filter((day) => Number.isInteger(day) && day >= 1 && day <= 7));
  const windows: Array<{ startMin: number; endMin: number }> = [];
  for (const window of effectiveSchedule.peak_windows) {
    const startMin = parseScheduleMinutes(window.start, false);
    const endMin = parseScheduleMinutes(window.end, true);
    if (startMin !== null && endMin !== null && startMin !== endMin) {
      windows.push({ startMin, endMin });
    }
  }
  const excludeCnHolidays = Boolean(effectiveSchedule.exclude_cn_holidays);
  const sig = `${[...weekdays].sort((a, b) => a - b).join(",")}|${windows.map((w) => `${w.startMin}-${w.endMin}`).join(",")}|${excludeCnHolidays ? 1 : 0}`;
  return {
    sig,
    weekdays,
    windows,
    excludeCnHolidays,
  };
}

function isPeakCompiled(epochMs: number, compiled: CompiledPeakSchedule): boolean {
  if (!compiled.weekdays.size || !compiled.windows.length) return false;
  if (compiled.excludeCnHolidays && isChinaHoliday(epochMs)) return false;

  const chinaTime = new Date(epochMs + CHINA_TIMEZONE_OFFSET_MS);
  const rawDay = chinaTime.getUTCDay();
  const weekday = rawDay === 0 ? 7 : rawDay;
  const prevWeekday = weekday === 1 ? 7 : weekday - 1;
  const minutes = chinaTime.getUTCHours() * 60 + chinaTime.getUTCMinutes();

  for (const window of compiled.windows) {
    if (window.startMin < window.endMin) {
      if (compiled.weekdays.has(weekday) && minutes >= window.startMin && minutes < window.endMin) return true;
    } else {
      const matchesTodayEvening = compiled.weekdays.has(weekday) && minutes >= window.startMin;
      const prevWasHoliday = compiled.excludeCnHolidays && isChinaHoliday(epochMs - 86_400_000);
      const matchesCarriedMidnight = compiled.weekdays.has(prevWeekday) && !prevWasHoliday && minutes < window.endMin;
      if (matchesTodayEvening || matchesCarriedMidnight) return true;
    }
  }
  return false;
}

function peakShareForBucketCompiled(
  bucketStartMs: number,
  bucketMs: number,
  compiled: CompiledPeakSchedule,
): number {
  if (!compiled.weekdays.size || !compiled.windows.length) return 0;
  if (bucketMs < HOUR_MS) {
    return isPeakCompiled(bucketStartMs, compiled) ? 1 : 0;
  }
  const minutes = Math.max(1, Math.min(MINUTES_PER_DAY, Math.round(bucketMs / MINUTE_MS)));
  let peakMinutes = 0;
  for (let offset = 0; offset < minutes; offset += 1) {
    if (isPeakCompiled(bucketStartMs + offset * MINUTE_MS, compiled)) {
      peakMinutes += 1;
    }
  }
  return peakMinutes / minutes;
}

/** One estimate owns the tile, time trend and model rows. Never price merged tokens. */
export function sumHourlyCost(
  series: OverviewTokenUsageBucket[],
  pricing: TokenPricingSettings,
  currency: Currency,
  options?: { bucketMs?: number },
): PricingEstimate {
  const result: PricingEstimate = { input: 0, output: 0, cacheRead: 0, total: 0, totalTokens: 0, models: [], hours: [] };
  const rows = new Map<string, ModelCostRow>();
  const resolvedBucketMs = options?.bucketMs ?? inferBucketDurationMs(series);
  // 批内缓存定价规则与预编译峰谷窗口，避免在数千个分桶循环中重复建 Map 与跑 HH:MM 正则。
  const ruleCache = new Map<string, ModelTokenPricing | null>();
  const compiledScheduleCache = new WeakMap<PeakSchedule, CompiledPeakSchedule>();
  const defaultCompiledSchedule = compilePeakSchedule(DEFAULT_PEAK_SCHEDULE);
  const peakShareCache = new Map<string, number>();

  const getCachedRule = (modelId: string, modelHash: string | null): ModelTokenPricing | null => {
    const cacheKey = `${modelId}\u0000${modelHash ?? ""}`;
    if (ruleCache.has(cacheKey)) return ruleCache.get(cacheKey) ?? null;
    const matched = lookupModelPricing(pricing, modelId, modelHash);
    ruleCache.set(cacheKey, matched);
    return matched;
  };

  const getCompiledSchedule = (schedule?: PeakSchedule | null): CompiledPeakSchedule => {
    if (!schedule) return defaultCompiledSchedule;
    const cached = compiledScheduleCache.get(schedule);
    if (cached) return cached;
    const compiled = compilePeakSchedule(schedule);
    compiledScheduleCache.set(schedule, compiled);
    return compiled;
  };

  for (const bucket of series) {
    let hourlyCost = 0;
    for (const model of bucket.models) {
      const modelName = model.model_id.trim();
      const key = modelName ? `name:${modelName}` : model.model_hash !== null ? `model:${model.model_hash}` : "unknown";
      const rule = getCachedRule(model.model_id, model.model_hash);
      const book = rule ? pricingFor(rule, currency) : null;
      const priced = Boolean(rule && book);
      const tokens = model.input_tokens + model.output_tokens + model.cache_read_tokens + model.cache_write_tokens;
      const label = modelName || model.display_name || "unknown";
      const row = rows.get(key) ?? {
        key,
        label,
        modelHash: model.model_hash,
        tokens: 0,
        calls: 0,
        cost: priced ? 0 : undefined,
        priced,
      };
      row.tokens += tokens;
      row.calls += model.llm_calls;
      result.totalTokens += tokens;

      if (rule && book) {
        const write1h = model.cache_write_1h_tokens ?? 0;
        const mod = parseTierModifiers(model.pricing_tier, write1h);
        const weightedWrite = effectiveCacheWriteTokens(model.cache_write_tokens, write1h);
        let input = 0;
        let output = 0;
        let cacheRead = 0;
        let cacheWrite = 0;
        if (rule.mode === "fixed") {
          input = priceTokens(model.input_tokens, book.fixed.input_per_million);
          output = priceTokens(model.output_tokens, book.fixed.output_per_million);
          cacheRead = priceTokens(model.cache_read_tokens, book.fixed.cache_read_per_million);
          cacheWrite = priceTokens(weightedWrite, book.fixed.cache_write_per_million ?? 0);
        } else {
          const compiled = getCompiledSchedule(rule.schedule);
          const shareKey = `${bucket.bucket_start_ms}|${compiled.sig}`;
          let peakShare = peakShareCache.get(shareKey);
          if (peakShare === undefined) {
            peakShare = peakShareForBucketCompiled(bucket.bucket_start_ms, resolvedBucketMs, compiled);
            peakShareCache.set(shareKey, peakShare);
          }
          if (peakShare >= 1) {
            input = priceTokens(model.input_tokens, book.peak.input_per_million);
            output = priceTokens(model.output_tokens, book.peak.output_per_million);
            cacheRead = priceTokens(model.cache_read_tokens, book.peak.cache_read_per_million);
            cacheWrite = priceTokens(weightedWrite, book.peak.cache_write_per_million ?? 0);
          } else if (peakShare <= 0) {
            input = priceTokens(model.input_tokens, book.off_peak.input_per_million);
            output = priceTokens(model.output_tokens, book.off_peak.output_per_million);
            cacheRead = priceTokens(model.cache_read_tokens, book.off_peak.cache_read_per_million);
            cacheWrite = priceTokens(weightedWrite, book.off_peak.cache_write_per_million ?? 0);
          } else {
            const offPeakShare = 1 - peakShare;
            input = peakShare * priceTokens(model.input_tokens, book.peak.input_per_million)
              + offPeakShare * priceTokens(model.input_tokens, book.off_peak.input_per_million);
            output = peakShare * priceTokens(model.output_tokens, book.peak.output_per_million)
              + offPeakShare * priceTokens(model.output_tokens, book.off_peak.output_per_million);
            cacheRead = peakShare * priceTokens(model.cache_read_tokens, book.peak.cache_read_per_million)
              + offPeakShare * priceTokens(model.cache_read_tokens, book.off_peak.cache_read_per_million);
            cacheWrite = peakShare * priceTokens(weightedWrite, book.peak.cache_write_per_million ?? 0)
              + offPeakShare * priceTokens(weightedWrite, book.off_peak.cache_write_per_million ?? 0);
          }
        }
        input *= mod.inputFactor;
        output *= mod.outputFactor;
        cacheRead *= mod.cacheReadFactor;
        cacheWrite *= mod.cacheWriteFactor;
        const cost = input + output + cacheRead + cacheWrite;
        result.input += input;
        result.output += output;
        result.cacheRead += cacheRead;
        result.cacheWrite = (result.cacheWrite ?? 0) + cacheWrite;
        row.priced = true;
        row.cost = (row.cost ?? 0) + cost;
        hourlyCost += cost;
      }
      rows.set(key, row);
    }
    result.hours.push({ bucket_start_ms: bucket.bucket_start_ms, cost: hourlyCost });
    result.total += hourlyCost;
  }
  result.models = [...rows.values()].sort((left, right) => right.tokens - left.tokens);
  return result;
}

/** Chunk on aligned hour boundaries so neither usage nor model identity is lost. */
export async function fetchHourlyUsage(
  range: { startMs: number; endMs: number },
  modelHashes: string[],
  sources?: string[],
): Promise<OverviewTokenUsageBucket[]> {
  const { startMs, endMs } = range;
  if (startMs < endMs - MAX_LOOKBACK_DAYS * 24 * HOUR_MS) {
    throw new RangeError("Pricing range exceeds 660 days");
  }
  const windows: { startMs: number; endMs: number }[] = [];
  let cursor = startMs;
  if (cursor < endMs && cursor % HOUR_MS !== 0) {
    const boundary = Math.ceil(cursor / HOUR_MS) * HOUR_MS;
    windows.push({ startMs: cursor, endMs: Math.min(boundary, endMs) });
    cursor = boundary;
  }
  const windowMs = CHUNK_HOURS * HOUR_MS;
  for (; cursor < endMs; cursor += windowMs) windows.push({ startMs: cursor, endMs: Math.min(cursor + windowMs, endMs) });
  const responses = await Promise.all(windows.map(window => api.overview({
    startMs: window.startMs,
    endMs: window.endMs,
    modelHashes,
    sources,
    bucketMs: HOUR_MS,
  })));
  return responses.flatMap(overview => overview.token_usage_series);
}
