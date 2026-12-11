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
import { priceTokens, pricingFor, type Currency } from "./tokenCost";

const MINUTE_MS = 60_000;
const HOUR_MS = 3_600_000;
const CHUNK_HOURS = 1320;
const MAX_LOOKBACK_DAYS = 660;
const MINUTES_PER_DAY = 24 * 60;

/** 峰谷规则统一采用中国标准时间东八区（UTC+8，无夏令时），避免随本机系统时区漂移。 */
export const CHINA_TIMEZONE_OFFSET_MS = 8 * HOUR_MS;
export const MAX_PEAK_WINDOWS = 12;

export const DEFAULT_PEAK_SCHEDULE: PeakSchedule = {
  weekdays: [1, 2, 3, 4, 5],
  peak_windows: [
    { start: "09:00", end: "12:00" },
    { start: "14:00", end: "18:00" },
  ],
};

export type PricingPeriod = "peak" | "off_peak";
export type CostBreakdown = { input: number; output: number; cacheRead: number };
export type CallCostEstimate = CostBreakdown & {
  cost: number;
  period: PricingPeriod | "fixed";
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
    };
  }
  const weekdays = Array.from(
    new Set(schedule.weekdays.filter((day) => Number.isInteger(day) && day >= 1 && day <= 7)),
  ).sort((left, right) => left - right);
  const peak_windows = Array.isArray(schedule.peak_windows)
    ? schedule.peak_windows.map((window) => ({ start: String(window.start ?? ""), end: String(window.end ?? "") }))
    : [];
  return { weekdays, peak_windows };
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

  return { weekdays, peak_windows: normalizedWindows };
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
      const matchesCarriedMidnight = daySet.has(prevWeekday) && minutes < endMin;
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
 * 按模型名称查找定价规则；若按名称尚无规则，则兼容回退读取历史上按 `model_hash` 保存的规则。
 */
export function lookupModelPricing(
  pricing: TokenPricingSettings,
  modelId: string,
  modelHash: string | null,
): ModelTokenPricing | null {
  const name = modelId.trim();
  if (name && Object.hasOwn(pricing.models, name)) {
    return pricing.models[name];
  }
  if (modelHash !== null && Object.hasOwn(pricing.models, modelHash)) {
    return pricing.models[modelHash];
  }
  return null;
}

/**
 * 估算单次模型调用的费用：按模型名称优先查找定价（支持自定义高峰时段 `rule.schedule`）。
 * 用户未配置规则或当前币种没有单价时返回 `null`，不再使用系统兜底价。
 * 仅对 `callInputTokens()` 扣减缓存后的非缓存输入计算常规输入费，避免与 `cache_read_tokens` 重复计价。
 */
export function estimateCallCost(
  call: Pick<LlmCall, "model_id" | "model_hash" | "created_at_ms" | "output_tokens"> & CallInputFields,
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

  const { freshInputTokens, cacheReadTokens } = callInputTokens(call);
  const input = priceTokens(freshInputTokens, price.input_per_million);
  const output = priceTokens(Math.max(0, call.output_tokens ?? 0), price.output_per_million);
  const cacheRead = priceTokens(cacheReadTokens, price.cache_read_per_million);
  return {
    input,
    output,
    cacheRead,
    cost: input + output + cacheRead,
    period,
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

function peakShareForBucket(bucketStartMs: number, bucketMs: number, schedule?: PeakSchedule | null): number {
  const effectiveSchedule = clonePeakSchedule(schedule);
  if (!effectiveSchedule.weekdays.length || !effectiveSchedule.peak_windows.length) return 0;
  if (bucketMs < HOUR_MS) {
    return pricingPeriodAt(bucketStartMs, effectiveSchedule) === "peak" ? 1 : 0;
  }
  const minutes = Math.max(1, Math.min(MINUTES_PER_DAY, Math.round(bucketMs / MINUTE_MS)));
  let peakMinutes = 0;
  for (let offset = 0; offset < minutes; offset += 1) {
    if (pricingPeriodAt(bucketStartMs + offset * MINUTE_MS, effectiveSchedule) === "peak") {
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

  for (const bucket of series) {
    let hourlyCost = 0;
    for (const model of bucket.models) {
      const modelName = model.model_id.trim();
      const key = modelName ? `name:${modelName}` : model.model_hash !== null ? `model:${model.model_hash}` : "unknown";
      const rule = lookupModelPricing(pricing, model.model_id, model.model_hash);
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
        let input = 0;
        let output = 0;
        let cacheRead = 0;
        if (rule.mode === "fixed") {
          input = priceTokens(model.input_tokens, book.fixed.input_per_million);
          output = priceTokens(model.output_tokens, book.fixed.output_per_million);
          cacheRead = priceTokens(model.cache_read_tokens, book.fixed.cache_read_per_million);
        } else {
          const peakShare = peakShareForBucket(bucket.bucket_start_ms, resolvedBucketMs, rule.schedule);
          if (peakShare >= 1) {
            input = priceTokens(model.input_tokens, book.peak.input_per_million);
            output = priceTokens(model.output_tokens, book.peak.output_per_million);
            cacheRead = priceTokens(model.cache_read_tokens, book.peak.cache_read_per_million);
          } else if (peakShare <= 0) {
            input = priceTokens(model.input_tokens, book.off_peak.input_per_million);
            output = priceTokens(model.output_tokens, book.off_peak.output_per_million);
            cacheRead = priceTokens(model.cache_read_tokens, book.off_peak.cache_read_per_million);
          } else {
            const offPeakShare = 1 - peakShare;
            input = peakShare * priceTokens(model.input_tokens, book.peak.input_per_million)
              + offPeakShare * priceTokens(model.input_tokens, book.off_peak.input_per_million);
            output = peakShare * priceTokens(model.output_tokens, book.peak.output_per_million)
              + offPeakShare * priceTokens(model.output_tokens, book.off_peak.output_per_million);
            cacheRead = peakShare * priceTokens(model.cache_read_tokens, book.peak.cache_read_per_million)
              + offPeakShare * priceTokens(model.cache_read_tokens, book.off_peak.cache_read_per_million);
          }
        }
        const cost = input + output + cacheRead;
        result.input += input;
        result.output += output;
        result.cacheRead += cacheRead;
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
export async function fetchHourlyUsage(range: { startMs: number; endMs: number }, modelHashes: string[]): Promise<OverviewTokenUsageBucket[]> {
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
  const responses = await Promise.all(windows.map(window => api.overview({ startMs: window.startMs, endMs: window.endMs, modelHashes, bucketMs: HOUR_MS })));
  return responses.flatMap(overview => overview.token_usage_series);
}
