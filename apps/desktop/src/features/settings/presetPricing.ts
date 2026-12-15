import type { CurrencyPricing, ModelTokenPricing, PeakSchedule, TokenPrice } from "../../shared/api";
import { clonePeakSchedule, DEFAULT_PEAK_SCHEDULE } from "../home/metrics/peakOffPeakPricing";
import { pricingFor, type Currency } from "../home/metrics/tokenCost";

export type PricingPresetEntry = {
  /** 模型标识（唯一主键，与定价规则键名一致） */
  modelId: string;
  /** 模型所属品牌/系列标签，便于列表分组与搜索 */
  vendorLabel: string;
  /** 内置参考定价规则 */
  rule: ModelTokenPricing;
};

function makePrice(input: number, output: number, cacheRead: number): TokenPrice {
  return {
    input_per_million: input,
    output_per_million: output,
    cache_read_per_million: cacheRead,
  };
}

function fixedRule(cnyPrice: TokenPrice, usdPrice: TokenPrice | null = null): ModelTokenPricing {
  const cny: CurrencyPricing = { fixed: cnyPrice, peak: cnyPrice, off_peak: cnyPrice };
  const usd: CurrencyPricing | null = usdPrice
    ? { fixed: usdPrice, peak: usdPrice, off_peak: usdPrice }
    : null;
  return {
    mode: "fixed",
    cny,
    usd,
    schedule: clonePeakSchedule(DEFAULT_PEAK_SCHEDULE),
  };
}

function peakOffPeakRule(
  offPeakCny: TokenPrice,
  peakCny: TokenPrice,
  schedule: PeakSchedule = DEFAULT_PEAK_SCHEDULE,
): ModelTokenPricing {
  return {
    mode: "peak_off_peak",
    cny: {
      // 全时段基础/闲时参考价与低谷时段保持一致，便于列表首列直观展示基础单价
      fixed: offPeakCny,
      peak: peakCny,
      off_peak: offPeakCny,
    },
    usd: null,
    schedule: clonePeakSchedule(schedule),
  };
}

/**
 * 内置常见大模型参考定价目录（按供应商归类排序，单位：人民币 ¥ / 百万 Tokens，含部分 USD 基准）。
 *
 * 注意：此清单仅作为「可查看 / 可一键应用」的参考预设，不会在数据库冷启动时强制写入；
 * 用户可按需一键全部应用、单行应用或在弹窗中调整后保存。
 */
export const PRESET_MODEL_PRICING: readonly PricingPresetEntry[] = [
  // DeepSeek
  {
    modelId: "deepseek-v4-pro",
    vendorLabel: "DeepSeek",
    rule: peakOffPeakRule(makePrice(4.5, 13.5, 0.15), makePrice(9, 27, 0.3)),
  },
  {
    modelId: "deepseek-v4.1-flash",
    vendorLabel: "DeepSeek",
    rule: peakOffPeakRule(makePrice(1, 4, 0.02), makePrice(2, 8, 0.04)),
  },
  // Gemini
  {
    modelId: "gemini-4-hydrogen",
    vendorLabel: "Gemini",
    rule: fixedRule(makePrice(10, 50, 0.5)),
  },
  {
    modelId: "gemini-4-neon",
    vendorLabel: "Gemini",
    rule: fixedRule(makePrice(20, 100, 1)),
  },
  {
    modelId: "gemini-4-carbon",
    vendorLabel: "Gemini",
    rule: fixedRule(makePrice(26, 133, 1.33)),
  },
  // 智谱 GLM
  {
    modelId: "glm-5.4",
    vendorLabel: "智谱 GLM",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.3",
    vendorLabel: "智谱 GLM",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.2",
    vendorLabel: "智谱 GLM",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.3-flash",
    vendorLabel: "智谱 GLM",
    rule: fixedRule(makePrice(0.8, 2.8, 0.23)),
  },
  // Kimi
  {
    modelId: "kimi-k3.1-pro",
    vendorLabel: "Kimi",
    rule: fixedRule(makePrice(13, 68, 1.3), makePrice(2, 10, 0.2)),
  },
  {
    modelId: "kimi-k3",
    vendorLabel: "Kimi",
    rule: fixedRule(makePrice(20, 100, 2), makePrice(3, 15, 0.3)),
  },
  {
    modelId: "kimi-k2.8-preview",
    vendorLabel: "Kimi",
    rule: fixedRule(makePrice(6.5, 27, 1.7)),
  },
  // Qwen
  {
    modelId: "qwen3.8-omni-flash",
    vendorLabel: "Qwen",
    rule: fixedRule(makePrice(0.8, 2.7, 0.1)),
  },
  {
    modelId: "qwen4-max",
    vendorLabel: "Qwen",
    rule: fixedRule(makePrice(10, 30, 0.5)),
  },
  // MiniMax
  {
    modelId: "minimax-m4",
    vendorLabel: "MiniMax",
    rule: fixedRule(makePrice(5, 20, 0.3), makePrice(0.8, 3.1, 0.05)),
  },
  {
    modelId: "minimax-m3.1-flash",
    vendorLabel: "MiniMax",
    rule: fixedRule(makePrice(1, 4, 0.1), makePrice(0.15, 0.6, 0.015)),
  },
  // OpenAI（人民币按 1 USD = 7 CNY 折算，USD 为官方标准短上下文单价）
  {
    modelId: "gpt-6.3-astra",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(56, 280, 2.8), makePrice(8, 40, 0.4)),
  },
  {
    modelId: "gpt-6.2-astra",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(56, 280, 2.8), makePrice(8, 40, 0.4)),
  },
  {
    modelId: "gpt-6.2-sol",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(14, 70, 0.7), makePrice(2, 10, 0.1)),
  },
  {
    modelId: "gpt-6.1-terra",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(7, 35, 0.35), makePrice(1, 5, 0.05)),
  },
  {
    modelId: "gpt-6.1-sol",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(14, 70, 0.7), makePrice(2, 10, 0.1)),
  },
  {
    modelId: "gpt-6-astra",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(70, 350, 7), makePrice(10, 50, 1)),
  },
  {
    modelId: "gpt-6-sol",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(14, 70, 1.4), makePrice(2, 10, 0.2)),
  },
  {
    modelId: "gpt-6-luna",
    vendorLabel: "OpenAI",
    rule: fixedRule(makePrice(0.7, 3.5, 0.07), makePrice(0.1, 0.5, 0.01)),
  },
  // MiMo
  {
    modelId: "mimo-v2.6-pro",
    vendorLabel: "MiMo",
    rule: fixedRule(makePrice(3, 6, 0.025)),
  },
] as const;

export const PRESET_PRICING_MAP: ReadonlyMap<string, PricingPresetEntry> = new Map(
  PRESET_MODEL_PRICING.map((entry) => [entry.modelId, entry]),
);

/** 深拷贝一份可安全编辑或保存的预设规则。 */
export function clonePricingRule(rule: ModelTokenPricing): ModelTokenPricing {
  return {
    mode: rule.mode,
    cny: rule.cny
      ? {
          fixed: { ...rule.cny.fixed },
          peak: { ...rule.cny.peak },
          off_peak: { ...rule.cny.off_peak },
        }
      : null,
    usd: rule.usd
      ? {
          fixed: { ...rule.usd.fixed },
          peak: { ...rule.usd.peak },
          off_peak: { ...rule.usd.off_peak },
        }
      : null,
    schedule: clonePeakSchedule(rule.schedule),
  };
}

function tokenPriceEqual(a: TokenPrice, b: TokenPrice): boolean {
  return (
    Math.abs(a.input_per_million - b.input_per_million) < 1e-9
    && Math.abs(a.output_per_million - b.output_per_million) < 1e-9
    && Math.abs(a.cache_read_per_million - b.cache_read_per_million) < 1e-9
  );
}

/**
 * 判断已保存规则在当前币种下是否已经与内置参考预设完全一致。
 * 用于提醒用户参考定价有更新（如从旧尾数小数切换为简洁整数基准）。
 */
export function isCurrencyRuleSynced(
  saved: ModelTokenPricing,
  preset: ModelTokenPricing,
  currency: Currency,
): boolean {
  const savedBook = pricingFor(saved, currency);
  const presetBook = pricingFor(preset, currency);
  if (!savedBook || !presetBook) return true;
  if (saved.mode !== preset.mode) return false;
  if (saved.mode === "fixed") {
    return tokenPriceEqual(savedBook.fixed, presetBook.fixed);
  }
  const aSched = clonePeakSchedule(saved.schedule);
  const bSched = clonePeakSchedule(preset.schedule);
  const scheduleSame =
    aSched.weekdays.length === bSched.weekdays.length
    && aSched.weekdays.every((d, i) => d === bSched.weekdays[i])
    && aSched.peak_windows.length === bSched.peak_windows.length
    && aSched.peak_windows.every(
      (w, i) => w.start === bSched.peak_windows[i].start && w.end === bSched.peak_windows[i].end,
    );
  return (
    scheduleSame
    && tokenPriceEqual(savedBook.peak, presetBook.peak)
    && tokenPriceEqual(savedBook.off_peak, presetBook.off_peak)
  );
}
