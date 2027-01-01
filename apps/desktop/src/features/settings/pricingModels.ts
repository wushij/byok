import type { IconifyIcon } from "@iconify/react/offline";
import { pluginText, type Model, type ModelFamily, type ModelTokenPricing, type PluginDescriptor } from "../../shared/api";
import type { Locale } from "../../i18n/runtime";
import { flatColorOrganizationIcon } from "../../shared/ui/icons";
import type { ModelSelectOption } from "../../shared/ui/ModelSelect";
import { inferModelFamily } from "../../shared/utils/modelFamily";
import { resolveModelVendorIcon, resolveVendorGroupIcon } from "../../shared/utils/modelFamilyIcon";
import { modelProviderName } from "../../shared/utils/modelProvider";
import { PRESET_MODEL_PRICING, PRESET_PRICING_MAP, VENDOR_GROUP_ORDER } from "./presetPricing";
import { isFreeModelId, matchPricingRule } from "./pricing/pricingMatcher";

export type PricingTargetInfo = {
  /** 模型名称列表下的主键（`model_id` / 插件 `modelId` / 独立命名定价键）。 */
  name: string;
  /** 模型库和插件中对应此模型名称的渠道名称集合（去重）。 */
  providers: string[];
  /** 模型库和插件中共享此模型名称的配置条目数。 */
  instanceCount: number;
  /** 对应的历史遗留键（如旧版按 `model_hash` 或 `plugin:...` 保存的键）。 */
  legacyKeys: string[];
};

export type PricingItemSource = "configured" | "plugin" | "saved" | "observed" | "preset";

export type PricingListItem = {
  name: string;
  providers: string[];
  instanceCount: number;
  legacyKeys: string[];
  sources: PricingItemSource[];
  icon?: IconifyIcon;
  iconSrc?: string;
  iconTile?: boolean;
  vendorLabel?: string;
  vendorGroup: string;
  /** 若按模型名直接命中或继承旧版 hash/父规则而生效，返回已落库规则 */
  rule?: ModelTokenPricing;
  inheritedLegacyKey: string | null;
  /** 若通过命名空间/区域/档位回退继承了父模型规则，则记录该父键名 */
  inheritedParentKey?: string | null;
  /** 若未配置显式规则但命中自动免费后缀（如 `-free` / `hy4free`），按 0 计价且不计入待配置 */
  isAutoFree?: boolean;
  /** 若内置参考表包含该模型，返回对应的预设规则 */
  presetRule?: ModelTokenPricing;
};

/** 列表按供应商聚类的展示顺序：与 `VENDOR_GROUP_ORDER` 对齐。 */
const VENDOR_SORT_ORDER: Record<string, number> = Object.fromEntries(
  VENDOR_GROUP_ORDER.map((group, index) => [group, index]),
);

type ModelSortKey = {
  hasVersion: boolean;
  major: number;
  minor: number;
  patch: number;
  hasDate: boolean;
  dateScore: number;
  isBase: boolean;
  normalized: string;
};

/**
 * 提取模型的版本与发布日期排序键（用于同供应商内“新模型在前、旧模型在后”）：
 * - 兼容 `claude-opus-5-6` 与 `claude-3-5-sonnet-20241022` 两种连字符顺序；
 * - 兼容 `gpt-6.3-astra`、`deepseek-v4.1-flash-1214`、`grok-4.20-0309` 等小数版本（小数按十进制比较，确保 `4.3 > 4.20`）；
 * - 自动忽略参数规模后缀（如 `235b`、`a35b`、`2.4t`）与命名空间前缀（`global:`）。
 */
/** 无显式版本号的新代际别名映射，确保 `gemini-helium`、`deepseek-flash` 等新模型排在对应世代前列。 */
const UNNUMBERED_GENERATION_HINTS: Readonly<Record<string, readonly [number, number]>> = {
  "gemini-helium": [4, 0],
  "gemini-flash-latest": [3, 0.9],
  "deepseek-flash": [4, 0.1],
  "gpt-daybreak-blue-latest": [6, 0],
  "gpt-daybreak-red-latest": [6, 0],
  "auto": [2, 0.5],
};

function parseModelSortKey(modelId: string): ModelSortKey {
  const lower = modelId.trim().toLowerCase();
  const sepIdx = Math.max(lower.lastIndexOf(":"), lower.lastIndexOf("/"));
  const clean = (sepIdx >= 0 ? lower.slice(sepIdx + 1) : lower).replace(/\[1m\]$/i, "").trim();

  const hinted = UNNUMBERED_GENERATION_HINTS[clean];
  if (hinted) {
    return {
      hasVersion: true,
      major: hinted[0],
      minor: hinted[1],
      patch: 0,
      hasDate: false,
      dateScore: 0,
      isBase: true,
      normalized: clean,
    };
  }

  let hasDate = false;
  let dateScore = 0;
  let withoutDate = clean;

  const yyyymmdd = /-(20\d{2})(0[1-9]|1[0-2])(0[1-9]|[12]\d|3[01])(?=-|$)/.exec(withoutDate);
  if (yyyymmdd) {
    hasDate = true;
    dateScore = Number(`${yyyymmdd[1]}${yyyymmdd[2]}${yyyymmdd[3]}`);
    withoutDate = withoutDate.slice(0, yyyymmdd.index) + withoutDate.slice(yyyymmdd.index + yyyymmdd[0].length);
  } else {
    const shortDate = /-(\d{2})(\d{2})(?=-|$)/.exec(withoutDate);
    if (shortDate) {
      const a = Number(shortDate[1]);
      const b = Number(shortDate[2]);
      if (a >= 24 && a <= 39 && b >= 1 && b <= 12) {
        hasDate = true;
        dateScore = Number(`20${shortDate[1]}${shortDate[2]}00`);
        withoutDate = withoutDate.slice(0, shortDate.index) + withoutDate.slice(shortDate.index + shortDate[0].length);
      } else if (a >= 1 && a <= 12 && b >= 1 && b <= 31) {
        hasDate = true;
        dateScore = a * 100 + b;
        withoutDate = withoutDate.slice(0, shortDate.index) + withoutDate.slice(shortDate.index + shortDate[0].length);
      }
    }
  }

  // 移除参数量后缀（235b、a35b、2.4t 等），避免误当成主版本号。
  const stripped = withoutDate
    .replace(/(?:^|-)a?\d+(?:\.\d+)?[bt](?=-|$)/g, "")
    .replace(/-\d+(?:k|m)(?=-|$)/g, "");

  let hasVersion = false;
  let major = 0;
  let minor = 0;
  let patch = 0;

  const dotVer = /(?:^|[-a-z])(\d+)\.(\d+)(?:\.(\d+))?(?=-|$|[a-z])/.exec(stripped);
  const claudeOld = /^claude-(\d+)-(\d+)(?=-|$)/.exec(stripped);
  const dashVer = /(?:^|[-])(\d+)-(\d+)(?=-|$)/.exec(stripped);
  const singleVer = /(?:^|[-a-z])(\d+)(?=-|$|[a-z])/.exec(stripped);

  if (dotVer) {
    hasVersion = true;
    major = Number(dotVer[1]);
    minor = Number(`0.${dotVer[2]}`);
    patch = dotVer[3] ? Number(dotVer[3]) : 0;
  } else if (claudeOld) {
    hasVersion = true;
    major = Number(claudeOld[1]);
    minor = Number(`0.${claudeOld[2]}`);
  } else if (dashVer) {
    hasVersion = true;
    major = Number(dashVer[1]);
    minor = Number(`0.${dashVer[2]}`);
  } else if (singleVer) {
    hasVersion = true;
    major = Number(singleVer[1]);
  }

  const isBase = !/-(high|xhigh|medium|low|minimal|thinking|preview|fast|ultra|sg|us|eu)$/.test(clean);
  return {
    hasVersion,
    major,
    minor,
    patch,
    hasDate,
    dateScore,
    isBase,
    normalized: clean,
  };
}

/** 同一供应商内按“新模型在前、旧模型在后”排序：主/次/修订号降序 → 无日期主名优先 → 日期降序 → 名称自然升序。 */
export function compareModelsNewestFirst(a: string, b: string): number {
  const ka = parseModelSortKey(a);
  const kb = parseModelSortKey(b);
  if (ka.hasVersion !== kb.hasVersion) return ka.hasVersion ? -1 : 1;
  if (ka.major !== kb.major) return kb.major - ka.major;
  if (Math.abs(ka.minor - kb.minor) > 1e-9) return kb.minor - ka.minor;
  if (ka.patch !== kb.patch) return kb.patch - ka.patch;
  if (ka.hasDate !== kb.hasDate) return ka.hasDate ? 1 : -1;
  if (ka.dateScore !== kb.dateScore) return kb.dateScore - ka.dateScore;
  if (ka.isBase !== kb.isBase) return ka.isBase ? -1 : 1;
  return ka.normalized.localeCompare(kb.normalized, "en", { numeric: true });
}

function resolveVendorGroup(name: string, explicitFamily?: ModelFamily | null, baseUrl = "", presetGroup?: string): string {
  if (presetGroup) return presetGroup;
  if (explicitFamily && explicitFamily !== "default") return explicitFamily;
  const inferred = inferModelFamily(name, baseUrl);
  if (inferred !== "default") return inferred;
  const lower = name.trim().toLowerCase();
  if (lower.includes("mimo")) return "mimo";
  if (lower.includes("step")) return "step";
  if (lower.includes("doubao")) return "doubao";
  if (lower.includes("hunyuan") || lower.startsWith("hy")) return "hunyuan";
  return "other";
}

export type PricingCatalog = {
  options: ModelSelectOption[];
  targets: Map<string, PricingTargetInfo>;
  items: PricingListItem[];
};

export type ResolvedPricingRule = {
  rule: ModelTokenPricing | undefined;
  /** 当前规则若继承自旧版 `model_hash` 键，则记录该旧键以便保存时自动升级迁移。 */
  inheritedLegacyKey: string | null;
  /** 当前规则若通过命名空间/区域/档位回退继承了父模型键，则记录该父键名（只读展示，不提供删除）。 */
  inheritedParentKey: string | null;
  legacyKeys: string[];
  providers: string[];
  instanceCount: number;
};

/**
 * 识别底层数据库残留的 16 位十六进制 `model_hash` 主键（例如 `091f23f88fe2dd77`）。
 * 若原模型已被删除、且未映射到任何现存模型名，则不再展示在定价界面中。
 */
export function isLegacyHashKey(key: string): boolean {
  return /^[0-9a-f]{16}$/i.test(key.trim());
}

function appendTarget(
  targets: Map<string, PricingTargetInfo>,
  name: string,
  provider: string,
  legacyKey: string,
  firstOptions: Map<string, ModelSelectOption>,
  optionFactory: () => ModelSelectOption,
) {
  const existing = targets.get(name);
  if (!existing) {
    firstOptions.set(name, optionFactory());
    targets.set(name, {
      name,
      providers: provider ? [provider] : [],
      instanceCount: 1,
      legacyKeys: legacyKey && legacyKey !== name ? [legacyKey] : [],
    });
    return;
  }
  existing.instanceCount += 1;
  if (provider && !existing.providers.includes(provider)) existing.providers.push(provider);
  if (legacyKey && legacyKey !== name && !existing.legacyKeys.includes(legacyKey)) {
    existing.legacyKeys.push(legacyKey);
  }
}

/**
 * 构建按模型名称去重的定价目录、列表模型行与兼容映射。
 *
 * - 同一模型名称（`model_id` / 插件 `modelId`）跨多渠道配置时合并为单一条目；
 * - 自动过滤未映射到现存模型的孤立 16 位哈希键（不再展示无意义的「历史模型」分组）；
 * - 返回完整的列表视图行 `items`，包含模型库、插件、独立配置与参考预设的统一视图。
 */
export function buildPricingCatalog(
  models: Model[],
  plugins: PluginDescriptor[],
  pricingModels: Record<string, ModelTokenPricing>,
  locale: Locale,
  observedModels: readonly string[] = [],
): PricingCatalog {
  const targets = new Map<string, PricingTargetInfo>();
  const customOptions = new Map<string, ModelSelectOption>();
  const pluginOptions = new Map<string, ModelSelectOption>();
  const observedOptions = new Map<string, ModelSelectOption>();
  const configuredNames = new Set<string>();
  const pluginNames = new Set<string>();
  const observedNames = new Set<string>();
  const tileNames = new Set<string>();
  const modelMetaByName = new Map<string, { family?: ModelFamily | null; baseUrl?: string }>();

  for (const model of models) {
    const name = model.model_id.trim() || model.model_hash;
    configuredNames.add(name);
    if (!modelMetaByName.has(name)) {
      modelMetaByName.set(name, { family: model.model_family, baseUrl: model.base_url });
    }
    const vendor = resolveModelVendorIcon(model);
    if (vendor.tile) tileNames.add(name);
    appendTarget(
      targets,
      name,
      modelProviderName(model),
      model.model_hash,
      customOptions,
      () => ({
        value: name,
        label: name,
        group: t("已配置模型"),
        icon: vendor.icon,
        iconSrc: vendor.src,
      }),
    );
  }

  for (const plugin of plugins) {
    for (const provider of plugin.providers) {
      if (!provider.configured) continue;
      const providerLabel = pluginText(provider.displayName, locale) || plugin.name;
      for (const model of provider.models) {
        if (!model.enabled) continue;
        const name = model.modelId.trim() || model.id;
        pluginNames.add(name);
        if (model.icon && (plugin.id.endsWith("grok-auth") || plugin.id.endsWith("codex-auth"))) {
          tileNames.add(name);
        }
        appendTarget(
          targets,
          name,
          providerLabel,
          model.id,
          customOptions.has(name) ? customOptions : pluginOptions,
          () => ({
            value: name,
            label: name,
            group: t("内置插件模型"),
            iconSrc: model.icon || undefined,
            icon: model.icon ? undefined : flatColorOrganizationIcon,
          }),
        );
      }
    }
  }

  const knownLegacyKeys = new Set<string>();
  for (const info of targets.values()) {
    for (const key of info.legacyKeys) knownLegacyKeys.add(key);
  }

  // 构建父模型匹配池（含已配置模型、插件模型、独立保存规则与内置预设）：
  // 会话日志里的带后缀变体（如 `gemini-4-hydrogen-tiered-xhigh`、`gemini-3.8-flash-medium`、
  // `global:deepseek-v4.1-flash-sg`、`GLM-5.4`）直接折叠到父模型行，不再重复刷出「未定价」。
  const baseMatchModels: Record<string, ModelTokenPricing> = {};
  for (const preset of PRESET_MODEL_PRICING) {
    baseMatchModels[preset.modelId] = preset.rule;
  }
  for (const name of targets.keys()) {
    if (!Object.hasOwn(baseMatchModels, name)) baseMatchModels[name] = pricingModels[name] ?? { mode: "fixed", cny: null, usd: null, schedule: { weekdays: [1, 2, 3, 4, 5], peak_windows: [] } };
  }
  for (const [key, rule] of Object.entries(pricingModels)) {
    if (!isLegacyHashKey(key) && !knownLegacyKeys.has(key)) {
      baseMatchModels[key] = rule;
    }
  }
  const basePricingPool = { models: baseMatchModels };

  const observedSkip = new Set(["unknown", "cursor", "antigravity"]);
  for (const rawName of observedModels) {
    const name = rawName.trim();
    if (!name || observedSkip.has(name.toLowerCase()) || isLegacyHashKey(name)) continue;
    observedNames.add(name);
    if (targets.has(name) || knownLegacyKeys.has(name) || PRESET_PRICING_MAP.has(name)) continue;
    // 若该带后缀/带命名空间/大小写不同的观察模型已能匹配到父模型且用户未单独覆盖保存，则不新建「未定价」行。
    const hasExplicitRule = Object.hasOwn(pricingModels, name);
    const parentMatch = !hasExplicitRule ? matchPricingRule(basePricingPool, name) : null;
    if (parentMatch) {
      observedNames.add(parentMatch.matchedKey);
      continue;
    }
    targets.set(name, { name, providers: [], instanceCount: 0, legacyKeys: [] });
    const vendor = resolveModelVendorIcon({ model_id: name });
    if (vendor.tile) tileNames.add(name);
    observedOptions.set(name, {
      value: name,
      label: name,
      group: t("近期调用模型"),
      icon: vendor.icon,
      iconSrc: vendor.src,
    });
  }

  const standaloneOptions: ModelSelectOption[] = [];
  const standaloneNames = new Set<string>();
  for (const key of Object.keys(pricingModels)) {
    if (targets.has(key) || knownLegacyKeys.has(key)) continue;
    // 跳过底层已被删除模型的孤立 16 位十六进制 hash，避免出现 `091f23f88fe2dd77` 这类乱码模型
    if (isLegacyHashKey(key)) continue;
    targets.set(key, { name: key, providers: [], instanceCount: 0, legacyKeys: [] });
    standaloneNames.add(key);
    const vendor = resolveModelVendorIcon({ model_id: key });
    if (vendor.tile) tileNames.add(key);
    standaloneOptions.push({
      value: key,
      label: key,
      group: t("独立定价模型"),
      icon: vendor.icon,
      iconSrc: vendor.src,
    });
  }

  const options = [
    ...customOptions.values(),
    ...pluginOptions.values(),
    ...observedOptions.values(),
    ...standaloneOptions,
  ];
  const optionByName = new Map(options.map((option) => [option.value, option]));

  // 构建统一的列表模型清单：优先呈现已入库/已配置模型，随后按序补充尚未落库的内置参考预设
  const orderedNames: string[] = [];
  const seenNames = new Set<string>();
  const pushName = (name: string) => {
    if (!name || seenNames.has(name)) return;
    seenNames.add(name);
    orderedNames.push(name);
  };

  for (const option of options) pushName(option.value);
  for (const preset of PRESET_MODEL_PRICING) pushName(preset.modelId);

  const catalogStub = { options, targets, items: [] as PricingListItem[] };
  const unsortedItems: PricingListItem[] = orderedNames.map((name) => {
    const info = targets.get(name);
    const resolved = resolvePricingRule(name, catalogStub, pricingModels);
    const preset = PRESET_PRICING_MAP.get(name);
    const option = optionByName.get(name);
    const meta = modelMetaByName.get(name);
    const vendorGroup = resolveVendorGroup(name, meta?.family, meta?.baseUrl, preset?.vendorGroup);
    const fallbackVendor = resolveModelVendorIcon({
      model_id: name,
      model_family: meta?.family ?? undefined,
      base_url: meta?.baseUrl,
    });
    const groupVendor = vendorGroup !== "other" ? resolveVendorGroupIcon(vendorGroup) : undefined;
    const vendor = option
      ? { icon: option.icon, src: option.iconSrc, tile: tileNames.has(name) }
      : groupVendor ?? fallbackVendor;

    const sources: PricingItemSource[] = [];
    if (configuredNames.has(name)) sources.push("configured");
    if (pluginNames.has(name)) sources.push("plugin");
    if (standaloneNames.has(name) || (resolved.rule && !resolved.inheritedParentKey)) sources.push("saved");
    if (observedNames.has(name)) sources.push("observed");
    if (preset) sources.push("preset");

    const isAutoFree = !resolved.rule && !preset && isFreeModelId(name);

    return {
      name,
      providers: info?.providers ?? [],
      instanceCount: info?.instanceCount ?? 0,
      legacyKeys: info?.legacyKeys ?? [],
      sources,
      icon: vendor.icon,
      iconSrc: vendor.src,
      iconTile: Boolean(vendor.tile),
      vendorLabel: preset?.vendorLabel,
      vendorGroup,
      rule: resolved.rule,
      inheritedLegacyKey: resolved.inheritedLegacyKey,
      ...(resolved.inheritedParentKey ? { inheritedParentKey: resolved.inheritedParentKey } : {}),
      ...(isAutoFree ? { isAutoFree: true } : {}),
      presetRule: preset?.rule,
    };
  });

  // 同供应商聚在一起展示；同一供应商内部按版本与日期倒序（新模型在前、旧模型在后）
  const items = unsortedItems
    .map((item, originalIndex) => ({ item, originalIndex }))
    .sort((left, right) => {
      const leftRank = VENDOR_SORT_ORDER[left.item.vendorGroup] ?? VENDOR_SORT_ORDER.other;
      const rightRank = VENDOR_SORT_ORDER[right.item.vendorGroup] ?? VENDOR_SORT_ORDER.other;
      if (leftRank !== rightRank) return leftRank - rightRank;
      const byVersion = compareModelsNewestFirst(left.item.name, right.item.name);
      if (byVersion !== 0) return byVersion;
      return left.originalIndex - right.originalIndex;
    })
    .map((entry) => entry.item);

  return { options, targets, items };
}

/**
 * 解析某个模型名称当前命中的价格规则：优先直查模型名本身，其次兼容读取归属它的旧 hash 规则。
 */
export function resolvePricingRule(
  targetName: string,
  catalog: PricingCatalog,
  pricingModels: Record<string, ModelTokenPricing>,
): ResolvedPricingRule {
  const info = catalog.targets.get(targetName);
  const legacyKeys = info?.legacyKeys ?? [];
  const providers = info?.providers ?? [];
  const instanceCount = info?.instanceCount ?? 0;

  if (targetName && Object.hasOwn(pricingModels, targetName)) {
    return {
      rule: pricingModels[targetName],
      inheritedLegacyKey: null,
      inheritedParentKey: null,
      legacyKeys,
      providers,
      instanceCount,
    };
  }
  for (const legacyKey of legacyKeys) {
    if (Object.hasOwn(pricingModels, legacyKey)) {
      return {
        rule: pricingModels[legacyKey],
        inheritedLegacyKey: legacyKey,
        inheritedParentKey: null,
        legacyKeys,
        providers,
        instanceCount,
      };
    }
  }
  // 与计费引擎一致：模型库里带命名空间/区域/档位后缀的变体自动继承父规则生效，避免误显「未定价」。
  const parentMatch = targetName ? matchPricingRule({ models: pricingModels }, targetName) : null;
  if (parentMatch) {
    return {
      rule: parentMatch.rule,
      inheritedLegacyKey: null,
      inheritedParentKey: parentMatch.matchedKey !== targetName ? parentMatch.matchedKey : null,
      legacyKeys,
      providers,
      instanceCount,
    };
  }
  return {
    rule: undefined,
    inheritedLegacyKey: null,
    inheritedParentKey: null,
    legacyKeys,
    providers,
    instanceCount,
  };
}
