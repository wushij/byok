import type { CurrencyPricing, ModelTokenPricing, PeakSchedule, TokenPrice } from "../../shared/api";
import { clonePeakSchedule, DEFAULT_PEAK_SCHEDULE } from "../home/metrics/peakOffPeakPricing";
import { pricingFor, USD_TO_CNY_RATE, type Currency } from "../home/metrics/tokenCost";
import { CC_REFERENCE_PRICING } from "./pricing/ccPresetCatalog";

export type PricingPresetEntry = {
  /** 模型标识（唯一主键，与定价规则键名一致） */
  modelId: string;
  /** 模型所属品牌/系列标签，便于列表分组与搜索 */
  vendorLabel: string;
  /** 供应商分组键（deepseek / gemini / openai / claude / qwen / glm / kimi / minimax / grok / mimo / step / doubao / hunyuan / other） */
  vendorGroup?: string;
  /** 内置参考定价规则 */
  rule: ModelTokenPricing;
};

function makePrice(input: number, output: number, cacheRead: number, cacheWrite?: number): TokenPrice {
  if (cacheWrite === undefined) {
    return {
      input_per_million: input,
      output_per_million: output,
      cache_read_per_million: cacheRead,
    };
  }
  return {
    input_per_million: input,
    output_per_million: output,
    cache_read_per_million: cacheRead,
    cache_write_per_million: cacheWrite,
  };
}

function fixedRule(cnyPrice: TokenPrice | null, usdPrice: TokenPrice | null = null): ModelTokenPricing {
  const cny: CurrencyPricing | null = cnyPrice
    ? { fixed: cnyPrice, peak: cnyPrice, off_peak: cnyPrice }
    : null;
  const usd: CurrencyPricing | null = usdPrice
    ? { fixed: usdPrice, peak: usdPrice, off_peak: usdPrice }
    : null;
  return {
    mode: "fixed",
    cny,
    usd,
    schedule: clonePeakSchedule(DEFAULT_PEAK_SCHEDULE),
    source: "preset",
  };
}

function round4(n: number): number {
  return Number(n.toFixed(4));
}

function peakOffPeakRule(
  offPeakCny: TokenPrice,
  peakCny: TokenPrice,
  schedule: PeakSchedule = DEFAULT_PEAK_SCHEDULE,
  explicitUsd?: { offPeak: TokenPrice; peak: TokenPrice },
): ModelTokenPricing {
  const offPeakUsd = explicitUsd?.offPeak ?? makePrice(
    round4(offPeakCny.input_per_million / USD_TO_CNY_RATE),
    round4(offPeakCny.output_per_million / USD_TO_CNY_RATE),
    round4(offPeakCny.cache_read_per_million / USD_TO_CNY_RATE),
    round4((offPeakCny.cache_write_per_million ?? 0) / USD_TO_CNY_RATE),
  );
  const peakUsd = explicitUsd?.peak ?? makePrice(
    round4(peakCny.input_per_million / USD_TO_CNY_RATE),
    round4(peakCny.output_per_million / USD_TO_CNY_RATE),
    round4(peakCny.cache_read_per_million / USD_TO_CNY_RATE),
    round4((peakCny.cache_write_per_million ?? 0) / USD_TO_CNY_RATE),
  );
  return {
    mode: "peak_off_peak",
    cny: { fixed: offPeakCny, peak: peakCny, off_peak: offPeakCny },
    usd: { fixed: offPeakUsd, peak: peakUsd, off_peak: offPeakUsd },
    schedule: { ...clonePeakSchedule(schedule), exclude_cn_holidays: true },
    source: "preset",
  };
}

export const VENDOR_GROUP_ORDER = [
  "deepseek",
  "gemini",
  "openai",
  "claude",
  "qwen",
  "glm",
  "kimi",
  "minimax",
  "grok",
  "mimo",
  "step",
  "doubao",
  "hunyuan",
  "other",
] as const;

export type VendorGroupId = (typeof VENDOR_GROUP_ORDER)[number];

export function vendorGroupLabel(group: string): string {
  switch (group) {
    case "deepseek": return "DeepSeek";
    case "gemini": return "Gemini";
    case "openai": return "OpenAI (GPT)";
    case "claude": return "Claude";
    case "qwen": return "Qwen";
    case "glm": return "智谱 GLM";
    case "kimi": return "Kimi";
    case "minimax": return "MiniMax";
    case "grok": return "Grok";
    case "mimo": return "MiMo";
    case "step": return "Step";
    case "doubao": return "豆包";
    case "hunyuan": return "混元";
    default: return t("其他");
  }
}

/**
 * BYOK 精选预设（保留原有中/美元参考单价与东八区峰谷时段规则；
 * 其余主流模型由 CC_REFERENCE_PRICING 自动补全，单一币种按 1 USD = 6.7 CNY 实时折算）。
 */
const CURATED_PRESETS: readonly PricingPresetEntry[] = [
  // DeepSeek
  {
    modelId: "deepseek-v4-pro",
    vendorLabel: "DeepSeek",
    vendorGroup: "deepseek",
    rule: peakOffPeakRule(
      makePrice(4.5, 13.5, 0.15),
      makePrice(9, 27, 0.3),
      DEFAULT_PEAK_SCHEDULE,
      {
        offPeak: makePrice(0.66, 1.98, 0.022, 0),
        peak: makePrice(1.32, 3.96, 0.044, 0),
      },
    ),
  },
  {
    modelId: "deepseek-v4.1-flash",
    vendorLabel: "DeepSeek",
    vendorGroup: "deepseek",
    rule: peakOffPeakRule(
      makePrice(1, 4, 0.02),
      makePrice(2, 8, 0.04),
      DEFAULT_PEAK_SCHEDULE,
      {
        offPeak: makePrice(0.15, 0.6, 0.003, 0),
        peak: makePrice(0.3, 1.2, 0.006, 0),
      },
    ),
  },
  {
    modelId: "deepseek-v4-flash",
    vendorLabel: "DeepSeek",
    vendorGroup: "deepseek",
    rule: peakOffPeakRule(makePrice(1, 4, 0.02), makePrice(2, 8, 0.04)),
  },
  {
    modelId: "deepseek-flash",
    vendorLabel: "DeepSeek",
    vendorGroup: "deepseek",
    rule: peakOffPeakRule(makePrice(1, 4, 0.02), makePrice(2, 8, 0.04)),
  },
  // Gemini（USD 官方基准，人民币统一按 1 USD = 6.7 CNY 实时折算）
  {
    modelId: "gemini-4-hydrogen",
    vendorLabel: "Gemini",
    vendorGroup: "gemini",
    rule: fixedRule(null, makePrice(1.5, 7.5, 0.075)),
  },
  {
    modelId: "gemini-4-neon",
    vendorLabel: "Gemini",
    vendorGroup: "gemini",
    rule: fixedRule(null, makePrice(3, 15, 0.15)),
  },
  {
    modelId: "gemini-4-carbon",
    vendorLabel: "Gemini",
    vendorGroup: "gemini",
    rule: fixedRule(null, makePrice(4, 20, 0.2)),
  },
  // 智谱 GLM
  {
    modelId: "glm-5.4",
    vendorLabel: "智谱 GLM",
    vendorGroup: "glm",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.3",
    vendorLabel: "智谱 GLM",
    vendorGroup: "glm",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.2",
    vendorLabel: "智谱 GLM",
    vendorGroup: "glm",
    rule: fixedRule(makePrice(8, 28, 2)),
  },
  {
    modelId: "glm-5.3-flash",
    vendorLabel: "智谱 GLM",
    vendorGroup: "glm",
    rule: fixedRule(makePrice(0.8, 2.8, 0.23)),
  },
  // Kimi
  {
    modelId: "kimi-k3.1-pro",
    vendorLabel: "Kimi",
    vendorGroup: "kimi",
    rule: fixedRule(makePrice(13, 68, 1.3, 13), makePrice(2, 10, 0.2, 2)),
  },
  {
    modelId: "kimi-k3",
    vendorLabel: "Kimi",
    vendorGroup: "kimi",
    rule: fixedRule(makePrice(20, 100, 2, 20), makePrice(3, 15, 0.3, 3)),
  },
  {
    modelId: "kimi-k2.8-preview",
    vendorLabel: "Kimi",
    vendorGroup: "kimi",
    rule: fixedRule(makePrice(6.5, 27, 1.7)),
  },
  // Qwen
  {
    modelId: "qwen3.8-omni-flash",
    vendorLabel: "Qwen",
    vendorGroup: "qwen",
    rule: fixedRule(makePrice(0.8, 2.7, 0.1)),
  },
  {
    modelId: "qwen4-max",
    vendorLabel: "Qwen",
    vendorGroup: "qwen",
    rule: fixedRule(makePrice(10, 30, 0.5, 12.5), makePrice(1.413, 4.24, 0.071, 1.767)),
  },
  // MiniMax
  {
    modelId: "minimax-m4",
    vendorLabel: "MiniMax",
    vendorGroup: "minimax",
    rule: fixedRule(makePrice(5, 20, 0.3), makePrice(0.8, 3.1, 0.05)),
  },
  {
    modelId: "minimax-m3.1-flash",
    vendorLabel: "MiniMax",
    vendorGroup: "minimax",
    rule: fixedRule(makePrice(1, 4, 0.1), makePrice(0.15, 0.6, 0.015)),
  },
  // OpenAI（仅存 USD 官方标准短上下文单价，人民币统一按 1 USD = 6.7 CNY 实时折算）
  {
    modelId: "gpt-6.3-astra",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(8, 40, 0.4, 10)),
  },
  {
    modelId: "gpt-6.2-astra",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(8, 40, 0.4, 10)),
  },
  {
    modelId: "gpt-6.2-sol",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(2, 10, 0.1, 2.5)),
  },
  {
    modelId: "gpt-6.1-terra",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(1, 5, 0.05, 1.25)),
  },
  {
    modelId: "gpt-6.1-sol",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(2, 10, 0.1, 2.5)),
  },
  {
    modelId: "gpt-6-astra",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(10, 50, 1, 12.5)),
  },
  {
    modelId: "gpt-6-sol",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(2, 10, 0.2, 2.5)),
  },
  {
    modelId: "gpt-6-luna",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(null, makePrice(0.1, 0.5, 0.01, 0.125)),
  },
  // OpenAI Codex 内部免费/备用池模型（订阅口径无独立 Token 收费，默认 0，可随时手工覆盖）
  {
    modelId: "codex-auto-review",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(makePrice(0, 0, 0, 0), makePrice(0, 0, 0, 0)),
  },
  {
    modelId: "gpt-reserve",
    vendorLabel: "OpenAI",
    vendorGroup: "openai",
    rule: fixedRule(makePrice(0, 0, 0, 0), makePrice(0, 0, 0, 0)),
  },
  // MiMo
  {
    modelId: "mimo-v2.6-pro",
    vendorLabel: "MiMo",
    vendorGroup: "mimo",
    rule: fixedRule(makePrice(3, 6, 0.025)),
  },
  // 混元
  {
    modelId: "hy3",
    vendorLabel: "混元",
    vendorGroup: "hunyuan",
    rule: fixedRule(null, makePrice(0.132, 0.528, 0.033)),
  },
];

/** 与精选峰谷规则同源的固定价变体，跳过以免一键导入后全天按单段价覆盖峰谷规则。 */
const SKIPPED_CC_VARIANTS = new Set([
  "deepseek-v4.1-flash-1017",
  "deepseek-v4.1-flash-1214",
  "deepseek-v4-flash-0731",
  "deepseek-v4-flash-vision-exp",
]);

function mergePresets(): PricingPresetEntry[] {
  const seen = new Set<string>();
  const out: PricingPresetEntry[] = [];
  for (const item of CURATED_PRESETS) {
    seen.add(item.modelId.toLowerCase());
    out.push(item);
  }
  for (const cc of CC_REFERENCE_PRICING) {
    const lower = cc.modelId.toLowerCase();
    if (lower.startsWith("global:")) continue;
    if (SKIPPED_CC_VARIANTS.has(lower)) continue;
    if (seen.has(lower)) continue;
    seen.add(cc.modelId.toLowerCase());
    const usdPrice = makePrice(cc.inputUsd, cc.outputUsd, cc.cacheReadUsd, cc.cacheWriteUsd);
    // 仅显式存放 USD 基准，人民币展示与编辑默认按 1 USD = 6.7 CNY 实时折算，避免双份漂移。
    // 避免模块顶层调用 t("其他") 导致切换界面语言后标签不更新。
    out.push({
      modelId: cc.modelId,
      vendorLabel: cc.vendorGroup === "other" ? "" : vendorGroupLabel(cc.vendorGroup),
      vendorGroup: cc.vendorGroup,
      rule: fixedRule(null, usdPrice),
    });
  }
  return out;
}

export const PRESET_MODEL_PRICING: readonly PricingPresetEntry[] = mergePresets();

export const PRESET_PRICING_MAP: ReadonlyMap<string, PricingPresetEntry> = new Map(
  PRESET_MODEL_PRICING.map((entry) => [entry.modelId, entry]),
);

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
    locked: Boolean(rule.locked),
    source: rule.source ?? null,
  };
}

function tokenPriceEqual(a: TokenPrice, b: TokenPrice): boolean {
  return (
    Math.abs(a.input_per_million - b.input_per_million) < 1e-6
    && Math.abs(a.output_per_million - b.output_per_million) < 1e-6
    && Math.abs(a.cache_read_per_million - b.cache_read_per_million) < 1e-6
    && Math.abs((a.cache_write_per_million ?? 0) - (b.cache_write_per_million ?? 0)) < 1e-6
  );
}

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
    Boolean(aSched.exclude_cn_holidays) === Boolean(bSched.exclude_cn_holidays)
    && aSched.weekdays.length === bSched.weekdays.length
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
