import type { IconifyIcon } from "@iconify/react/offline";
import { pluginText, type Model, type ModelFamily, type ModelTokenPricing, type PluginDescriptor } from "../../shared/api";
import type { Locale } from "../../i18n/runtime";
import { flatColorOrganizationIcon } from "../../shared/ui/icons";
import type { ModelSelectOption } from "../../shared/ui/ModelSelect";
import { inferModelFamily } from "../../shared/utils/modelFamily";
import { resolveModelVendorIcon } from "../../shared/utils/modelFamilyIcon";
import { modelProviderName } from "../../shared/utils/modelProvider";
import { PRESET_MODEL_PRICING, PRESET_PRICING_MAP } from "./presetPricing";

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
  /** 若按模型名直接命中或继承旧版 hash 规则而生效，返回已落库规则 */
  rule?: ModelTokenPricing;
  inheritedLegacyKey: string | null;
  /** 若内置参考表包含该模型，返回对应的预设规则 */
  presetRule?: ModelTokenPricing;
};

/** 列表按供应商聚类的展示顺序：DeepSeek 排最前，其后依次为 Gemini、GLM、Kimi、Qwen、MiniMax、Claude、OpenAI、Grok、MiMo 与其它 */
const VENDOR_SORT_ORDER: Record<string, number> = {
  deepseek: 0,
  gemini: 1,
  glm: 2,
  kimi: 3,
  qwen: 4,
  minimax: 5,
  claude: 6,
  openai: 7,
  grok: 8,
  mimo: 9,
  other: 99,
};

function resolveVendorGroup(name: string, explicitFamily?: ModelFamily | null, baseUrl = ""): string {
  if (explicitFamily && explicitFamily !== "default") return explicitFamily;
  const inferred = inferModelFamily(name, baseUrl);
  if (inferred !== "default") return inferred;
  if (name.trim().toLowerCase().includes("mimo")) return "mimo";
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

  const observedSkip = new Set(["unknown", "cursor"]);
  for (const rawName of observedModels) {
    const name = rawName.trim();
    if (!name || observedSkip.has(name.toLowerCase()) || isLegacyHashKey(name)) continue;
    observedNames.add(name);
    if (targets.has(name) || knownLegacyKeys.has(name) || PRESET_PRICING_MAP.has(name)) continue;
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
    const fallbackVendor = resolveModelVendorIcon({
      model_id: name,
      model_family: meta?.family ?? undefined,
      base_url: meta?.baseUrl,
    });
    const vendor = option
      ? { icon: option.icon, src: option.iconSrc, tile: tileNames.has(name) }
      : fallbackVendor;
    const vendorGroup = resolveVendorGroup(name, meta?.family, meta?.baseUrl);

    const sources: PricingItemSource[] = [];
    if (configuredNames.has(name)) sources.push("configured");
    if (pluginNames.has(name)) sources.push("plugin");
    if (standaloneNames.has(name) || resolved.rule) sources.push("saved");
    if (observedNames.has(name)) sources.push("observed");
    if (preset) sources.push("preset");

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
      presetRule: preset?.rule,
    };
  });

  // 同供应商聚在一起展示；同一供应商内部按原始收录顺序排列
  const items = unsortedItems
    .map((item, originalIndex) => ({ item, originalIndex }))
    .sort((left, right) => {
      const leftRank = VENDOR_SORT_ORDER[left.item.vendorGroup] ?? VENDOR_SORT_ORDER.other;
      const rightRank = VENDOR_SORT_ORDER[right.item.vendorGroup] ?? VENDOR_SORT_ORDER.other;
      if (leftRank !== rightRank) return leftRank - rightRank;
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
        legacyKeys,
        providers,
        instanceCount,
      };
    }
  }
  return {
    rule: undefined,
    inheritedLegacyKey: null,
    legacyKeys,
    providers,
    instanceCount,
  };
}
