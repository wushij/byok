/**
 * 统一的多级模型定价匹配器（与服务端 `external_usage/normalize.rs` 规则一致）：
 * 1. 剥离 `[1m]` 后缀；
 * 2. 精确匹配原值或 `model_hash`；
 * 3. 小写精确匹配；
 * 4. 剥离命名空间前缀（`:` 或 `/`）；
 * 5. 递归剥离日期（`-YYYYMMDD`）及思考/档位后缀（`-xhigh`/`-high`/`-tiered` 等）。
 */
import type { ModelTokenPricing, TokenPricingSettings } from "../../../shared/api";

export type PricingMatchResult = {
  matchedKey: string;
  rule: ModelTokenPricing;
  exact: boolean;
};

const ZERO_PRICE = {
  input_per_million: 0,
  output_per_million: 0,
  cache_read_per_million: 0,
  cache_write_per_million: 0,
} as const;

/** 自动免费模型共用的只读零元规则（不落库，用户显式保存规则时优先覆盖）。 */
export const FREE_ZERO_PRICING_RULE: ModelTokenPricing = {
  mode: "fixed",
  cny: { fixed: { ...ZERO_PRICE }, peak: { ...ZERO_PRICE }, off_peak: { ...ZERO_PRICE } },
  usd: { fixed: { ...ZERO_PRICE }, peak: { ...ZERO_PRICE }, off_peak: { ...ZERO_PRICE } },
  schedule: { weekdays: [1, 2, 3, 4, 5], peak_windows: [] },
  source: "free",
};

/**
 * 识别免费渠道模型后缀（与服务端 `normalize::is_free_model_id` 保持一致）：
 * - 支持 `-free`、`_free`、`:free` 结尾（如 `deepseek-v4-flash-free`、`mimo-v2-pro-free`）；
 * - 支持 `<数字>free` 结尾（如 `hy4free`），避免误伤普通英文单词。
 */
export function isFreeModelId(rawModelId: string): boolean {
  const clean = rawModelId.trim().replace(/\[1m\]$/i, "").trim().toLowerCase();
  if (!clean) return false;
  return /[-_:]free$/.test(clean) || /\dfree$/.test(clean);
}

const STRIPPABLE_SUFFIXES = [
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
] as const;

/** Antigravity 历史版本省略世代号或带内部标记的精确别名（避免泛化误伤其他模型）。 */
const MODEL_ALIASES: Readonly<Record<string, string>> = {
  "gemini-hydrogen": "gemini-4-hydrogen",
  "gemini-neon": "gemini-4-neon",
  "gemini-3.8-flash-n": "gemini-3.8-flash",
};

function stripKnownSuffix(value: string): string {
  if (value.length > 9 && /-\d{8}$/.test(value)) {
    return value.slice(0, -9);
  }
  if (value.length > 7 && /-\d{6}$/.test(value)) {
    return value.slice(0, -7);
  }
  if (value.length > 5 && /-\d{4}$/.test(value)) {
    return value.slice(0, -5);
  }
  for (const suffix of STRIPPABLE_SUFFIXES) {
    if (value.endsWith(suffix) && value.length > suffix.length) {
      return value.slice(0, -suffix.length);
    }
  }
  return value;
}

function swapClaudeVersionSep(value: string): string | null {
  if (!value.startsWith("claude-")) return null;
  if (/(\d)\.(\d)/.test(value)) return value.replace(/(\d)\.(\d)/, "$1-$2");
  if (/(\d)-(\d)/.test(value)) return value.replace(/(\d)-(\d)/, "$1.$2");
  return null;
}

function normalizeDashMinorVersion(value: string): string | null {
  const trimmed = value.replace(/-\d{6}$/, "");
  const match = /^(.*-\d)-(\d)$/.exec(trimmed);
  return match ? `${match[1]}.${match[2]}` : null;
}

export function pricingCandidateKeys(rawModelId: string): string[] {
  const out: string[] = [];
  const push = (value: string) => {
    const v = value.trim().toLowerCase();
    if (v && !out.includes(v)) out.push(v);
  };
  const clean = rawModelId.trim().replace(/\[1m\]$/i, "").trim().toLowerCase();
  if (!clean) return out;
  push(clean);

  const colonIdx = clean.lastIndexOf(":");
  const slashIdx = clean.lastIndexOf("/");
  const sepIdx = Math.max(colonIdx, slashIdx);
  const strippedNs = sepIdx >= 0 ? clean.slice(sepIdx + 1) : clean;
  push(strippedNs);

  for (const base of [clean, strippedNs]) {
    let current = base;
    for (let step = 0; step < 4; step += 1) {
      const next = stripKnownSuffix(current);
      if (next === current) break;
      push(next);
      current = next;
    }
  }

  // 与服务端 `normalize.rs` 对齐：精确别名、Claude 点号/连字符互换与横杠小数版本号归一化。
  for (const item of [...out]) {
    const alias = MODEL_ALIASES[item];
    if (alias) push(alias);
    const alt = swapClaudeVersionSep(item);
    if (alt) push(alt);
    const dotted = normalizeDashMinorVersion(item);
    if (dotted) push(dotted);
  }
  return out;
}

const lowerIndexCache = new WeakMap<Record<string, unknown>, { keys: string[]; index: Map<string, string> }>();

function getLowerIndex(models: TokenPricingSettings["models"]): Map<string, string> {
  const keys = Object.keys(models);
  const cached = lowerIndexCache.get(models);
  // 逐键比对引用，防止原地删 1 增 1（总数不变）时命中陈旧小写索引。
  if (cached && cached.keys.length === keys.length && keys.every((k, i) => k === cached.keys[i])) {
    return cached.index;
  }
  const index = new Map<string, string>();
  for (const key of keys) {
    const lower = key.trim().toLowerCase();
    if (lower && !index.has(lower)) index.set(lower, key);
  }
  lowerIndexCache.set(models, { keys, index });
  return index;
}

/**
 * 在规则表中按多级回退规则查找模型单价，返回命中的规则键名与是否精确命中。
 */
export function matchPricingRule(
  pricing: TokenPricingSettings,
  modelId: string,
  modelHash: string | null = null,
): PricingMatchResult | null {
  const models = pricing.models;
  const trimmed = modelId.trim();
  if (trimmed && Object.hasOwn(models, trimmed)) {
    return { matchedKey: trimmed, rule: models[trimmed], exact: true };
  }
  if (modelHash && Object.hasOwn(models, modelHash)) {
    return { matchedKey: modelHash, rule: models[modelHash], exact: true };
  }

  const lowerIndex = getLowerIndex(models);

  const candidates = pricingCandidateKeys(trimmed);
  for (let i = 0; i < candidates.length; i += 1) {
    const actualKey = lowerIndex.get(candidates[i]);
    if (actualKey) {
      return {
        matchedKey: actualKey,
        rule: models[actualKey],
        exact: i === 0,
      };
    }
  }
  return null;
}
