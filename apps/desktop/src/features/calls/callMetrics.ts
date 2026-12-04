import type { LlmCall } from "../../shared/api";
import { currencySymbol, type Currency } from "../home/metrics/tokenCost";

/** 首字延迟超过该阈值（毫秒）时高亮提示慢响应。 */
export const SLOW_FIRST_TOKEN_MS = 3_000;

export type CacheHitSummary = {
  hit: boolean;
  percent: number;
  readTokens: number;
  totalInputTokens: number;
};

export type CallInputBreakdown = {
  /** 非缓存输入 Token（按服务端与各协议入库口径拆解，不包含 cache_read / cache_write）。 */
  freshInputTokens: number;
  /** 缓存读取 Token。 */
  cacheReadTokens: number;
  /** 缓存写入 Token。 */
  cacheWriteTokens: number;
  /** 完整提示词总输入 Token（等于 freshInput + cacheRead + cacheWrite）。 */
  totalInputTokens: number;
};

export type CallInputFields = Pick<LlmCall, "input_tokens" | "cache_read_tokens">
  & Partial<Pick<LlmCall, "request_type" | "provider_type" | "context_input_tokens" | "cache_write_tokens" | "usage">>;

function nonNegativeTokenCount(value: number | null | undefined): number | null {
  return typeof value === "number" && Number.isFinite(value) ? Math.max(0, value) : null;
}

/**
 * 统一拆解单次调用的非缓存输入与总输入 Token：
 * - 后端对 Anthropic 协议将 `input_tokens` 记为非缓存输入、完整输入记在 `context_input_tokens`；
 * - 对 OpenAI Chat / Responses 等非 Anthropic 协议，`input_tokens` 直接记录上游总输入（已包含 `cache_read_tokens` 与 `cache_write_tokens`）。
 * 此处与服务端 `overview.rs::fresh_input_sql()` 保持完全一致口径，避免重复计入缓存导致命中率封顶在 50% 或费用多算。
 */
export function callInputTokens(call: CallInputFields): CallInputBreakdown {
  const rawInput = nonNegativeTokenCount(call.input_tokens);
  const cacheReadTokens = nonNegativeTokenCount(call.cache_read_tokens) ?? 0;
  const cacheWriteTokens = nonNegativeTokenCount(call.cache_write_tokens) ?? 0;
  const cachedSum = cacheReadTokens + cacheWriteTokens;
  const explicitContext = nonNegativeTokenCount(call.context_input_tokens)
    ?? nonNegativeTokenCount(call.usage?.context_input_tokens);
  const isAnthropic = call.request_type === "anthropic" || call.provider_type === "anthropic";

  if (explicitContext !== null) {
    const totalInputTokens = Math.max(explicitContext, cachedSum);
    return {
      freshInputTokens: Math.max(0, totalInputTokens - cachedSum),
      cacheReadTokens,
      cacheWriteTokens,
      totalInputTokens,
    };
  }

  if (rawInput === null) {
    return {
      freshInputTokens: 0,
      cacheReadTokens,
      cacheWriteTokens,
      totalInputTokens: cachedSum,
    };
  }

  if (isAnthropic) {
    return {
      freshInputTokens: rawInput,
      cacheReadTokens,
      cacheWriteTokens,
      totalInputTokens: rawInput + cachedSum,
    };
  }

  const totalInputTokens = Math.max(rawInput, cachedSum);
  return {
    freshInputTokens: Math.max(0, totalInputTokens - cachedSum),
    cacheReadTokens,
    cacheWriteTokens,
    totalInputTokens,
  };
}

/**
 * 提取可用于计算生成阶段耗时的首字锚点（优先首帧有效响应 TTFR，其次首包响应 TTFB）。
 */
export function firstTokenAnchorMs(
  call: Pick<LlmCall, "ttfr_ms" | "ttfb_ms">,
): number | null {
  if (typeof call.ttfr_ms === "number" && Number.isFinite(call.ttfr_ms) && call.ttfr_ms >= 0) {
    return call.ttfr_ms;
  }
  if (typeof call.ttfb_ms === "number" && Number.isFinite(call.ttfb_ms) && call.ttfb_ms >= 0) {
    return call.ttfb_ms;
  }
  return null;
}

/**
 * 模型生成耗时（毫秒）：总耗时扣掉首字前排队与建立连接的等待时间。
 */
export function outputGenerationMs(
  call: Pick<LlmCall, "duration_ms" | "ttfr_ms" | "ttfb_ms">,
): number | null {
  if (typeof call.duration_ms !== "number" || !Number.isFinite(call.duration_ms) || call.duration_ms <= 0) {
    return null;
  }
  const firstToken = firstTokenAnchorMs(call);
  if (firstToken !== null && call.duration_ms > firstToken) {
    return call.duration_ms - firstToken;
  }
  return call.duration_ms;
}

/**
 * 输出速度（tokens/s）：仅统计成功请求，且若存在首字时间戳但总耗时不大于首字则视为异常不计算，
 * 避免得出失真的极高瞬时速率。
 */
export function outputTokensPerSec(
  call: Pick<LlmCall, "status" | "output_tokens" | "duration_ms" | "ttfr_ms" | "ttfb_ms">,
): number | null {
  if (call.status !== "completed") return null;
  if (typeof call.output_tokens !== "number" || !Number.isFinite(call.output_tokens) || call.output_tokens <= 0) {
    return null;
  }
  if (typeof call.duration_ms !== "number" || !Number.isFinite(call.duration_ms) || call.duration_ms <= 0) {
    return null;
  }
  const firstToken = firstTokenAnchorMs(call);
  if (firstToken !== null && call.duration_ms <= firstToken) {
    return null;
  }
  const genMs = outputGenerationMs(call);
  if (genMs === null || !Number.isFinite(genMs) || genMs <= 0) {
    return null;
  }
  return (call.output_tokens / genMs) * 1000;
}

/** 速度展示格式：≥ 100 取整（148），其余保留一位小数（38.6）。 */
export function formatTokenSpeed(speed: number): string {
  const rounded = Math.round(speed * 10) / 10;
  return rounded >= 100 ? String(Math.round(rounded)) : rounded.toFixed(1);
}

/** 是否为流式响应。 */
export function isStreamingCall(call: Pick<LlmCall, "stream_event_count">): boolean {
  return typeof call.stream_event_count === "number" && call.stream_event_count > 1;
}

/** 是否属于高首字延迟预警样本（≥ 3000ms）。 */
export function isSlowFirstToken(ttfbMs: number | null | undefined): boolean {
  return typeof ttfbMs === "number" && Number.isFinite(ttfbMs) && ttfbMs >= SLOW_FIRST_TOKEN_MS;
}

/**
 * 提示词缓存命中统计：
 * - 上游未返回 `cache_read_tokens` 时返回 `null`（不显示，与「明确未命中」区分开）。
 * - 使用 `callInputTokens()` 统一协议口径后的 `totalInputTokens` 计算，确保命中率可真实达到 100%。
 */
export function callCacheHitSummary(call: CallInputFields): CacheHitSummary | null {
  const read = call.cache_read_tokens;
  if (typeof read !== "number" || !Number.isFinite(read) || read < 0) {
    return null;
  }
  const { cacheReadTokens, totalInputTokens } = callInputTokens(call);

  if (cacheReadTokens > 0) {
    const percent = totalInputTokens > 0
      ? Math.min(100, Math.round((cacheReadTokens / totalInputTokens) * 100))
      : 100;
    return { hit: true, percent, readTokens: cacheReadTokens, totalInputTokens };
  }
  if (totalInputTokens > 0) {
    return { hit: false, percent: 0, readTokens: 0, totalInputTokens };
  }
  return null;
}

export type CallsCacheHitSummary = {
  /** 按总输入 Token 加权计算的缓存命中率（0..1）；无缓存采样调用时为 null。 */
  rate: number | null;
  readTokens: number;
  totalInputTokens: number;
};

/** 汇总多条调用的提示词缓存命中率（按总输入 Token 加权；未采集缓存数据的调用不稀释结果）。 */
export function callsCacheHitSummary(calls: readonly CallInputFields[]): CallsCacheHitSummary {
  let readTokens = 0;
  let totalInputTokens = 0;
  let count = 0;
  for (const call of calls) {
    const hit = callCacheHitSummary(call);
    if (hit !== null) {
      readTokens += hit.readTokens;
      totalInputTokens += hit.totalInputTokens;
      count += 1;
    }
  }
  return {
    rate: count > 0 && totalInputTokens > 0 ? Math.max(0, Math.min(1, readTokens / totalInputTokens)) : null,
    readTokens,
    totalInputTokens,
  };
}

/** 单次调用的估算费用展示格式：小额保留 4 位小数（如 ¥0.0070），较大金额保留 2 位小数。 */
export function formatCallCost(cost: number, currency: Currency): string {
  const symbol = currencySymbol(currency);
  if (!Number.isFinite(cost) || cost <= 0) {
    return `${symbol}0.0000`;
  }
  return Math.abs(cost) >= 10 ? `${symbol}${cost.toFixed(2)}` : `${symbol}${cost.toFixed(4)}`;
}

/** 单次调用的 6 位高精度费用，用于悬浮明细提示。 */
export function formatCallCostExact(cost: number, currency: Currency): string {
  const symbol = currencySymbol(currency);
  if (!Number.isFinite(cost) || cost <= 0) {
    return `${symbol}0.000000`;
  }
  return `${symbol}${cost.toFixed(6)}`;
}
