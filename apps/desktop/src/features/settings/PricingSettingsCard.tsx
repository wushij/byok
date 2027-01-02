import { useEffect, useMemo, useState } from "react";
import {
  api,
  type CurrencyPricing,
  type ExternalPricingCandidate,
  type ExternalPricingPreview,
  type ModelTokenPricing,
  type PeakSchedule,
  type PeakTimeWindow,
  type PricingMode,
  type TokenPrice,
} from "../../shared/api";
import { appStore, useAppStoreSelector } from "../../shared/store/appStore";
import { Button } from "../../shared/ui/Button";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { CurrencySwitch, useDisplayCurrency, useExchangeRate } from "../../shared/ui/CurrencySwitch";
import { FormField, TextInput } from "../../shared/ui/FormControls";
import { Icon } from "../../shared/ui/Icon";
import { Modal } from "../../shared/ui/Modal";
import { SearchInput } from "../../shared/ui/SearchInput";
import { Select } from "../../shared/ui/Select";
import { Switch } from "../../shared/ui/Switch";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useI18n } from "../../i18n/store";
import {
  addIcon,
  clockIcon,
  refreshIcon,
  trashIcon,
} from "../../shared/ui/icons";
import controls from "../../shared/ui/Controls.module.scss";
import toolbar from "../../shared/ui/Toolbar.module.scss";
import { runBatchedWrites } from "../../shared/utils/batchWrite";
import { resolveModelVendorIcon, resolveVendorGroupIcon } from "../../shared/utils/modelFamilyIcon";
import {
  CHINA_HOLIDAY_COUNT,
  CHINA_HOLIDAY_GROUPS,
  clonePeakSchedule,
  DEFAULT_PEAK_SCHEDULE,
  formatPeakScheduleSummary,
  formatScheduleMinutes,
  isCrossMidnightWindow,
  MAX_PEAK_WINDOWS,
  parseScheduleMinutes,
  validateAndNormalizePeakSchedule,
  weekdayShortLabels,
} from "../home/metrics/peakOffPeakPricing";
import {
  currencySymbol,
  formatExchangeRate,
  pricingFor,
  roundPrice,
  type Currency,
} from "../home/metrics/tokenCost";
import { useMessage } from "../../shared/ui/message";
import {
  buildPricingCatalog,
  resolvePricingRule,
  type PricingListItem,
} from "./pricingModels";
import {
  clonePricingRule,
  PRESET_MODEL_PRICING,
  PRESET_PRICING_MAP,
  VENDOR_GROUP_ORDER,
  vendorGroupLabel,
} from "./presetPricing";
import { ExchangeRateModal } from "./pricing/ExchangeRateModal";
import { ExternalPricingSyncModal } from "./pricing/ExternalPricingSyncModal";
import { matchPricingRule } from "./pricing/pricingMatcher";
import { VendorPricingGroup } from "./pricing/VendorPricingGroup";
import styles from "./PricingSettingsCard.module.scss";

type PriceDraft = {
  input_per_million: string;
  output_per_million: string;
  cache_read_per_million: string;
  cache_write_per_million: string;
};

type PricingDraft = {
  mode: PricingMode;
  fixed: PriceDraft;
  peak: PriceDraft;
  offPeak: PriceDraft;
  schedule: PeakSchedule;
  locked: boolean;
};

type StatusFilter = "all" | "active" | "unconfigured";

type EditorState = {
  mode: "create" | "edit";
  modelName: string;
  draft: PricingDraft;
};

const WEEKDAY_NUMBERS = [1, 2, 3, 4, 5, 6, 7] as const;

const emptyRule = (): ModelTokenPricing => ({
  mode: "fixed",
  cny: null,
  usd: null,
  schedule: clonePeakSchedule(DEFAULT_PEAK_SCHEDULE),
});

function toPriceDraft(price?: TokenPrice): PriceDraft {
  return {
    input_per_million: price ? String(roundPrice(price.input_per_million, 4)) : "",
    output_per_million: price ? String(roundPrice(price.output_per_million, 4)) : "",
    cache_read_per_million: price ? String(roundPrice(price.cache_read_per_million, 4)) : "",
    cache_write_per_million: price ? String(roundPrice(price.cache_write_per_million ?? 0, 4)) : "0",
  };
}

function toDraft(rule: ModelTokenPricing, currency: Currency): PricingDraft {
  const book = pricingFor(rule, currency);
  return {
    mode: rule.mode,
    fixed: toPriceDraft(book?.fixed),
    peak: toPriceDraft(book?.peak),
    offPeak: toPriceDraft(book?.off_peak),
    schedule: clonePeakSchedule(rule.schedule),
    locked: Boolean(rule.locked),
  };
}

function toPrice(draft: PriceDraft, group: string): TokenPrice {
  const parse = (key: keyof PriceDraft, label: string, allowEmpty = false) => {
    const value = draft[key];
    if (allowEmpty && !value.trim()) return 0;
    const price = Number(value);
    if (!value.trim() || !Number.isFinite(price) || price < 0) {
      throw new Error(t("{label}必须是非负数", { label: `${group} · ${label}` }));
    }
    return price;
  };
  return {
    input_per_million: parse("input_per_million", t("输入价格（缓存未命中）")),
    output_per_million: parse("output_per_million", t("输出价格")),
    cache_read_per_million: parse("cache_read_per_million", t("缓存读取价格（缓存命中）")),
    cache_write_per_million: parse("cache_write_per_million", t("缓存写入价格"), true),
  };
}

function priceDraftsEqual(left: PriceDraft, right: PriceDraft): boolean {
  return left.input_per_million.trim() === right.input_per_million.trim()
    && left.output_per_million.trim() === right.output_per_million.trim()
    && left.cache_read_per_million.trim() === right.cache_read_per_million.trim()
    && left.cache_write_per_million.trim() === right.cache_write_per_million.trim();
}

function toSettings(
  draft: PricingDraft,
  base: ModelTokenPricing,
  currency: Currency,
): ModelTokenPricing {
  const fixed = draft.mode === "fixed"
    ? toPrice(draft.fixed, t("全时段"))
    : toPrice(draft.offPeak, t("低谷时段"));
  const peak = draft.mode === "fixed" ? fixed : toPrice(draft.peak, t("高峰时段"));
  const offPeak = draft.mode === "fixed" ? fixed : toPrice(draft.offPeak, t("低谷时段"));
  const schedule = draft.mode === "peak_off_peak"
    ? validateAndNormalizePeakSchedule(draft.schedule, true)
    : validateAndNormalizePeakSchedule(clonePeakSchedule(base.schedule), false);
  const directMissing = currency === "CNY" ? !base.cny : !base.usd;
  const fallbackExists = currency === "CNY" ? Boolean(base.usd) : Boolean(base.cny);
  const initial = toDraft(base, currency);
  const pricesUnchanged = draft.mode === "fixed"
    ? priceDraftsEqual(draft.fixed, initial.fixed)
    : priceDraftsEqual(draft.peak, initial.peak) && priceDraftsEqual(draft.offPeak, initial.offPeak);
  // 单币种规则在另一币种视图保存且未改动价格时（如只切换锁定开关），不固化汇率折算副本。
  if (directMissing && fallbackExists && pricesUnchanged) {
    return {
      ...base,
      mode: draft.mode,
      schedule,
      locked: draft.locked,
    };
  }
  const book: CurrencyPricing = { fixed, peak, off_peak: offPeak };
  return {
    ...base,
    mode: draft.mode,
    [currency === "CNY" ? "cny" : "usd"]: book,
    schedule,
    locked: draft.locked,
    source: "manual",
  };
}

function schedulesEqual(left: PeakSchedule, right: PeakSchedule): boolean {
  if (
    Boolean(left.exclude_cn_holidays) !== Boolean(right.exclude_cn_holidays)
    || left.weekdays.length !== right.weekdays.length
    || left.peak_windows.length !== right.peak_windows.length
  ) {
    return false;
  }
  return left.weekdays.every((day, index) => day === right.weekdays[index])
    && left.peak_windows.every(
      (window, index) =>
        window.start.trim() === right.peak_windows[index].start.trim()
        && window.end.trim() === right.peak_windows[index].end.trim(),
    );
}

function nextWindowSuggestion(existing: PeakTimeWindow[]): PeakTimeWindow {
  if (existing.length === 0) return { start: "09:00", end: "18:00" };
  const lastEnd = parseScheduleMinutes(existing[existing.length - 1].end, true);
  if (lastEnd !== null && lastEnd < 23 * 60) {
    const startMin = Math.min(23 * 60, lastEnd + 60);
    const endMin = Math.min(24 * 60, startMin + 120);
    if (startMin < endMin) {
      return {
        start: formatScheduleMinutes(startMin),
        end: formatScheduleMinutes(endMin),
      };
    }
  }
  return { start: "19:00", end: "22:00" };
}

function PriceFields({
  draft,
  unit,
  onChange,
}: {
  draft: PriceDraft;
  unit: string;
  onChange: (next: PriceDraft) => void;
}) {
  const field = (key: keyof PriceDraft, label: string) => (
    <FormField label={label}>
      <TextInput
        type="number"
        min={0}
        step="any"
        value={draft[key]}
        onChange={event => onChange({ ...draft, [key]: event.target.value })}
      />
    </FormField>
  );
  return (
    <div className={styles.priceGrid}>
      {field("input_per_million", t("输入价格（缓存未命中，{unit}/1M）", { unit }))}
      {field("output_per_million", t("输出价格（{unit}/1M）", { unit }))}
      {field("cache_read_per_million", t("缓存读取价格（缓存命中，{unit}/1M）", { unit }))}
      {field("cache_write_per_million", t("缓存写入价格（{unit}/1M）", { unit }))}
    </div>
  );
}

function PeakScheduleEditor({
  schedule,
  onChange,
}: {
  schedule: PeakSchedule;
  onChange: (next: PeakSchedule) => void;
}) {
  const [holidaysExpanded, setHolidaysExpanded] = useState(false);
  const dayLabels = weekdayShortLabels();
  const isWorkdayPreset = schedulesEqual(schedule, DEFAULT_PEAK_SCHEDULE);
  const offPeakNightPreset: PeakSchedule = {
    weekdays: [1, 2, 3, 4, 5, 6, 7],
    peak_windows: [{ start: "08:30", end: "00:30" }],
  };
  const isNightOffPeakPreset = schedulesEqual(schedule, offPeakNightPreset);
  const isWorkdays = schedule.weekdays.length === 5
    && schedule.weekdays.every((day, idx) => day === idx + 1);
  const isEveryDay = schedule.weekdays.length === 7;

  const scheduleProblem = useMemo(() => {
    try {
      validateAndNormalizePeakSchedule(schedule, true);
      return null;
    } catch (error) {
      return error instanceof Error ? error.message : String(error);
    }
  }, [schedule]);

  const toggleWeekday = (day: number) => {
    const exists = schedule.weekdays.includes(day);
    const weekdays = exists
      ? schedule.weekdays.filter(item => item !== day)
      : [...schedule.weekdays, day].sort((left, right) => left - right);
    onChange({ ...schedule, weekdays });
  };

  const updateWindow = (index: number, patch: Partial<PeakTimeWindow>) => {
    const peak_windows = schedule.peak_windows.map((item, idx) =>
      idx === index ? { ...item, ...patch } : item,
    );
    onChange({ ...schedule, peak_windows });
  };

  const normalizeWindowField = (index: number, field: "start" | "end") => {
    const current = schedule.peak_windows[index];
    if (!current) return;
    const parsed = parseScheduleMinutes(current[field], field === "end");
    if (parsed === null) return;
    updateWindow(index, { [field]: formatScheduleMinutes(parsed) });
  };

  const removeWindow = (index: number) => {
    onChange({
      ...schedule,
      peak_windows: schedule.peak_windows.filter((_, idx) => idx !== index),
    });
  };

  const addWindow = () => {
    if (schedule.peak_windows.length >= MAX_PEAK_WINDOWS) return;
    onChange({
      ...schedule,
      peak_windows: [...schedule.peak_windows, nextWindowSuggestion(schedule.peak_windows)],
    });
  };

  return (
    <div className={styles.schedulePanel}>
      <div className={styles.scheduleHeader}>
        <div className={styles.scheduleHeading}>
          <Icon icon={clockIcon} size="1.05em" />
          <span className={styles.sectionTitle}>{t("高峰生效时间")}</span>
          <span className={styles.tzBadge}>{t("中国标准时间 · 东八区 (UTC+8)")}</span>
        </div>
        <div className={styles.quickLinks}>
          <button
            type="button"
            className={styles.quickChip}
            data-active={isWorkdayPreset || undefined}
            onClick={() => onChange({
              ...clonePeakSchedule(DEFAULT_PEAK_SCHEDULE),
              exclude_cn_holidays: Boolean(schedule.exclude_cn_holidays),
            })}
          >
            {t("工作日默认")}
          </button>
          <button
            type="button"
            className={styles.quickChip}
            data-active={isNightOffPeakPreset || undefined}
            onClick={() => onChange({
              ...clonePeakSchedule(offPeakNightPreset),
              exclude_cn_holidays: Boolean(schedule.exclude_cn_holidays),
            })}
          >
            {t("每天错峰 08:30–次日 00:30")}
          </button>
        </div>
      </div>

      <div className={styles.subSection}>
        <div className={styles.subHeader}>
          <span className={styles.subLabel}>{t("适用星期")}</span>
          <div className={styles.quickLinks}>
            <button
              type="button"
              className={styles.quickChip}
              data-active={isWorkdays || undefined}
              onClick={() => onChange({ ...schedule, weekdays: [1, 2, 3, 4, 5] })}
            >
              {t("仅工作日")}
            </button>
            <button
              type="button"
              className={styles.quickChip}
              data-active={isEveryDay || undefined}
              onClick={() => onChange({ ...schedule, weekdays: [...WEEKDAY_NUMBERS] })}
            >
              {t("每天")}
            </button>
          </div>
        </div>
        <div className={styles.weekdayGrid} role="group" aria-label={t("高峰适用星期")}>
          {WEEKDAY_NUMBERS.map(day => {
            const active = schedule.weekdays.includes(day);
            return (
              <button
                key={day}
                type="button"
                className={styles.weekdayPill}
                aria-pressed={active}
                onClick={() => toggleWeekday(day)}
              >
                {dayLabels[day]}
              </button>
            );
          })}
        </div>
      </div>

      <div className={styles.subSection}>
        <div className={styles.subHeader}>
          <span className={styles.subLabel}>{t("高峰时间段（24 小时制 HH:MM）")}</span>
          <span className={styles.subHint}>{t("结束早于开始即跨至次日；其余时间按低谷计价")}</span>
        </div>

        {schedule.peak_windows.length === 0 ? (
          <div className={styles.emptyWindows}>{t("当前未配置高峰时段，将全天按低谷单价计价。")}</div>
        ) : (
          <div className={styles.windowList}>
            {schedule.peak_windows.map((window, index) => {
              const startMin = parseScheduleMinutes(window.start, false);
              const endMin = parseScheduleMinutes(window.end, true);
              const sameBounds = startMin !== null && endMin !== null && startMin === endMin;
              const startInvalid = startMin === null || sameBounds;
              const endInvalid = endMin === null || sameBounds;
              const crossMidnight = !sameBounds && isCrossMidnightWindow(window);

              return (
                <div key={index} className={styles.windowRow}>
                  <span className={styles.windowIndex}>{index + 1}</span>
                  <div className={styles.timeRange}>
                    <TextInput
                      type="text"
                      inputMode="numeric"
                      maxLength={5}
                      placeholder="09:00"
                      value={window.start}
                      aria-label={t("第 {index} 组高峰开始时间", { index: index + 1 })}
                      className={styles.timeInput}
                      data-invalid={startInvalid || undefined}
                      onChange={event => updateWindow(index, { start: event.target.value })}
                      onBlur={() => normalizeWindowField(index, "start")}
                    />
                    <span className={styles.timeSeparator} aria-hidden="true">—</span>
                    <TextInput
                      type="text"
                      inputMode="numeric"
                      maxLength={5}
                      placeholder="18:00"
                      value={window.end}
                      aria-label={t("第 {index} 组高峰结束时间", { index: index + 1 })}
                      className={styles.timeInput}
                      data-invalid={endInvalid || undefined}
                      onChange={event => updateWindow(index, { end: event.target.value })}
                      onBlur={() => normalizeWindowField(index, "end")}
                    />
                  </div>
                  {crossMidnight && <span className={styles.crossDayTag}>{t("跨至次日")}</span>}
                  <button
                    type="button"
                    className={[controls.iconButton, controls.danger, styles.removeWindow].join(" ")}
                    aria-label={t("删除第 {index} 组高峰时段", { index: index + 1 })}
                    onClick={() => removeWindow(index)}
                  >
                    <Icon icon={trashIcon} size="1.05em" />
                  </button>
                </div>
              );
            })}
          </div>
        )}

        <div className={styles.windowActions}>
          <Button
            size="small"
            disabled={schedule.peak_windows.length >= MAX_PEAK_WINDOWS}
            onClick={addWindow}
          >
            <Icon icon={addIcon} size="1em" />
            <span>{t("添加高峰时段")}</span>
          </Button>
          <span className={styles.subHint}>{t("结束时间支持写至 24:00")}</span>
        </div>
      </div>

      <div className={styles.switchCard}>
        <div className={styles.switchRow}>
          <div className={styles.switchCopy}>
            <span className={styles.switchTitle}>{t("跳过中国法定节假日")}</span>
            <span className={styles.switchDesc}>
              {t("开启后，2026–2027 年落在周一至周五的法定节假日全天按低谷价计算；旧规则默认关闭，开启后保存即可生效。")}
              {" "}
              <button
                type="button"
                className={styles.inlineLink}
                onClick={() => setHolidaysExpanded(prev => !prev)}
              >
                {holidaysExpanded
                  ? t("收起日期")
                  : t("查看内置日期（{count} 天）", { count: CHINA_HOLIDAY_COUNT })}
              </button>
            </span>
          </div>
          <Switch
            checked={Boolean(schedule.exclude_cn_holidays)}
            label={t("跳过中国法定节假日")}
            onChange={checked => onChange({ ...schedule, exclude_cn_holidays: checked })}
          />
        </div>
        {holidaysExpanded && (
          <div className={styles.holidayList}>
            {CHINA_HOLIDAY_GROUPS.map(group => (
              <div key={group.year} className={styles.holidayGroup}>
                <span className={styles.holidayYear}>{group.year}</span>
                <span className={styles.holidayDates}>{group.dates.join("、")}</span>
              </div>
            ))}
          </div>
        )}
      </div>

      {scheduleProblem && (
        <div className={styles.scheduleError} role="alert">
          {scheduleProblem}
        </div>
      )}
    </div>
  );
}

export function PricingSettingsCard() {
  const pricing = useAppStoreSelector(state => state.pricing);
  const pricingLoaded = useAppStoreSelector(state => state.pricingLoaded);
  const models = useAppStoreSelector(state => state.models);
  const plugins = useAppStoreSelector(state => state.plugins);
  const calls = useAppStoreSelector(state => state.calls);
  const overviewSeries = useAppStoreSelector(state => state.overview.token_usage_series);
  const { locale } = useI18n();
  const currency = useDisplayCurrency();
  const exchangeRate = useExchangeRate();
  const [rateModalOpen, setRateModalOpen] = useState(false);
  const unit = currencySymbol(currency);
  const message = useMessage();

  const [extObserved, setExtObserved] = useState<Array<{ model_id: string; source: string; calls: number }>>([]);
  useEffect(() => {
    let active = true;
    void api.observedExternalModels()
      .then(rows => { if (active && Array.isArray(rows)) setExtObserved(rows); })
      .catch(() => {});
    return () => { active = false; };
  }, []);

  const observedSources = useMemo(() => {
    const map = new Map<string, string[]>();
    const addSource = (key: string, source: string) => {
      const list = map.get(key) ?? [];
      if (!list.includes(source)) list.push(source);
      map.set(key, list);
    };
    const matchPool: Record<string, ModelTokenPricing> = {};
    for (const preset of PRESET_MODEL_PRICING) matchPool[preset.modelId] = preset.rule;
    for (const [k, v] of Object.entries(pricing.models)) matchPool[k] = v;
    for (const row of extObserved) {
      const id = row.model_id.trim();
      if (!id) continue;
      addSource(id, row.source);
      const matched = matchPricingRule({ models: matchPool }, id);
      if (matched && matched.matchedKey !== id) {
        addSource(matched.matchedKey, row.source);
      }
    }
    return map;
  }, [extObserved, pricing.models]);

  const observedModels = useMemo(() => {
    const names = new Set<string>();
    for (const call of calls) {
      const id = call.model_id.trim();
      if (id) names.add(id);
    }
    for (const bucket of overviewSeries) {
      for (const model of bucket.models) {
        const id = model.model_id.trim();
        if (id) names.add(id);
      }
    }
    for (const row of extObserved) {
      const id = row.model_id.trim();
      if (id) names.add(id);
    }
    return [...names];
  }, [calls, overviewSeries, extObserved]);

  const catalog = useMemo(
    () => buildPricingCatalog(models, plugins, pricing.models, locale, observedModels),
    [models, plugins, pricing.models, locale, observedModels],
  );

  const [query, setQuery] = useState("");
  const [statusFilter, setStatusFilter] = useState<StatusFilter>("all");
  const [editor, setEditor] = useState<EditorState | null>(null);
  const [presetVendor, setPresetVendor] = useState<string>("deepseek");
  const [removeTarget, setRemoveTarget] = useState<PricingListItem | null>(null);
  const [saving, setSaving] = useState(false);
  const [syncLoading, setSyncLoading] = useState(false);
  const [syncPreview, setSyncPreview] = useState<ExternalPricingPreview | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const [expandedGroups, setExpandedGroups] = useState<Set<string>>(() => {
    try {
      const raw = localStorage.getItem("byok.pricing.expanded-groups");
      if (raw) return new Set(JSON.parse(raw) as string[]);
    } catch { /* ignore */ }
    return new Set();
  });

  useEffect(() => {
    try {
      localStorage.setItem("byok.pricing.expanded-groups", JSON.stringify([...expandedGroups]));
    } catch { /* ignore */ }
  }, [expandedGroups]);

  useEffect(() => {
    const timer = window.setInterval(() => setNowMs(Date.now()), 60_000);
    return () => window.clearInterval(timer);
  }, []);

  useEffect(() => {
    setEditor(null);
  }, [currency]);

  const counts = useMemo(() => {
    let active = 0;
    let unconfigured = 0;
    for (const item of catalog.items) {
      if ((item.rule && pricingFor(item.rule, currency)) || item.isAutoFree) active += 1;
      else unconfigured += 1;
    }
    return { all: catalog.items.length, active, unconfigured };
  }, [catalog.items, currency]);

  const filteredItems = useMemo(() => {
    const trimmed = query.trim().toLowerCase();
    return catalog.items.filter(item => {
      const hasActiveRule = Boolean((item.rule && pricingFor(item.rule, currency)) || item.isAutoFree);
      if (statusFilter === "active" && !hasActiveRule) return false;
      if (statusFilter === "unconfigured" && hasActiveRule) return false;
      if (!trimmed) return true;
      const providersText = item.providers.join(" ").toLowerCase();
      const vendorText = (item.vendorLabel ?? "").toLowerCase();
      return (
        item.name.toLowerCase().includes(trimmed)
        || providersText.includes(trimmed)
        || vendorText.includes(trimmed)
        || item.vendorGroup.toLowerCase().includes(trimmed)
      );
    });
  }, [catalog.items, currency, query, statusFilter]);

  const groupedItems = useMemo(() => {
    const byVendor = new Map<string, PricingListItem[]>();
    for (const item of filteredItems) {
      const list = byVendor.get(item.vendorGroup) ?? [];
      list.push(item);
      byVendor.set(item.vendorGroup, list);
    }
    return VENDOR_GROUP_ORDER
      .filter(group => byVendor.has(group))
      .map(group => ({ group, items: byVendor.get(group)! }));
  }, [filteredItems]);

  const missingPresetsInCurrency = useMemo(
    () => catalog.items.filter(item => {
      if (!item.presetRule || !pricingFor(item.presetRule, currency)) return false;
      const existing = item.rule ? pricingFor(item.rule, currency) : null;
      return !existing;
    }),
    [catalog.items, currency],
  );

  const toggleGroup = (group: string) => {
    setExpandedGroups(prev => {
      const next = new Set(prev);
      if (next.has(group)) next.delete(group);
      else next.add(group);
      return next;
    });
  };

  const allExpanded = groupedItems.length > 0 && groupedItems.every(g => expandedGroups.has(g.group));
  const toggleAllGroups = () => {
    if (allExpanded) setExpandedGroups(new Set());
    else setExpandedGroups(new Set(groupedItems.map(g => g.group)));
  };

  const applyBatchPresets = async (targets: PricingListItem[]) => {
    if (targets.length === 0) return;
    try {
      setSaving(true);
      const failures = await runBatchedWrites(targets, async item => {
        const next = buildMergedRule(item.name, item.presetRule!);
        const ok = await appStore.updatePricingSettings(item.name, next);
        if (!ok) throw new Error(appStore.getSnapshot().error ?? t("保存失败"));
        await cleanupLegacyKeys(item.legacyKeys);
      });
      if (failures.length === 0) {
        message(t("已为 {count} 个模型导入参考定价", { count: targets.length }));
      } else {
        message.error(t("部分预设应用失败：{names}", { names: failures.map(f => f.item.name).join("、") }));
      }
    } finally {
      setSaving(false);
    }
  };

  const openPricingSync = async () => {
    try {
      setSyncLoading(true);
      const preview = await api.previewExternalPricing();
      setSyncPreview(preview);
    } catch (cause) {
      message.error(cause);
    } finally {
      setSyncLoading(false);
    }
  };

  const applyPricingSync = async (items: ExternalPricingCandidate[]) => {
    try {
      setSaving(true);
      const res = await api.applyExternalPricing(items.map(item => ({
        model_id: item.model_id,
        input_per_million: item.input_per_million,
        output_per_million: item.output_per_million,
        cache_read_per_million: item.cache_read_per_million,
        cache_write_per_million: item.cache_write_per_million,
      })));
      const refreshed = await appStore.refreshPricing();
      if (!refreshed) {
        message.error(t("读取失败"));
        return;
      }
      setSyncPreview(null);
      message(
        t("已同步 {count} 条参考定价（锁定跳过 {locked} · 峰谷保护跳过 {peak}）", {
          count: res.applied,
          locked: res.skipped_locked,
          peak: res.skipped_peak_off_peak,
        }),
      );
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const cleanupLegacyKeys = async (keys: string[]) => {
    for (const legacyKey of keys) {
      if (Object.hasOwn(appStore.getSnapshot().pricing.models, legacyKey)) {
        await appStore.removePricingSettings(legacyKey);
      }
    }
  };

  const presetGroups = useMemo(() => {
    const byVendor = new Map<string, typeof PRESET_MODEL_PRICING[number][]>();
    for (const preset of PRESET_MODEL_PRICING) {
      if (!pricingFor(preset.rule, currency)) continue;
      const group = preset.vendorGroup || "other";
      const list = byVendor.get(group) ?? [];
      list.push(preset);
      byVendor.set(group, list);
    }
    return VENDOR_GROUP_ORDER
      .filter(group => byVendor.has(group))
      .map(group => ({
        group,
        label: vendorGroupLabel(group),
        items: byVendor.get(group)!,
      }));
  }, [currency]);

  const activePresetGroup = useMemo(
    () => presetGroups.find(item => item.group === presetVendor) ?? presetGroups[0] ?? null,
    [presetGroups, presetVendor],
  );

  const openCreateModal = () => {
    setPresetVendor(presetGroups[0]?.group ?? "deepseek");
    setEditor({
      mode: "create",
      modelName: "",
      draft: toDraft(emptyRule(), currency),
    });
  };

  const openEditModal = (item: PricingListItem) => {
    const existingBook = item.rule ? pricingFor(item.rule, currency) : null;
    const seedRule = existingBook
      ? item.rule!
      : item.presetRule && pricingFor(item.presetRule, currency)
        ? clonePricingRule(item.presetRule)
        : item.rule ?? emptyRule();
    setEditor({
      mode: "edit",
      modelName: item.name,
      draft: toDraft(seedRule, currency),
    });
  };

  const fillPresetIntoCreate = (modelId: string) => {
    const preset = PRESET_PRICING_MAP.get(modelId);
    if (!preset) return;
    const resolved = resolvePricingRule(modelId, catalog, pricing.models);
    const seedRule = resolved.rule && pricingFor(resolved.rule, currency)
      ? resolved.rule
      : clonePricingRule(preset.rule);
    setEditor({
      mode: "create",
      modelName: modelId,
      draft: toDraft(seedRule, currency),
    });
  };

  const buildMergedRule = (targetName: string, presetRule: ModelTokenPricing): ModelTokenPricing => {
    const resolved = resolvePricingRule(targetName, catalog, pricing.models);
    const existing = resolved.rule;
    if (!existing) return clonePricingRule(presetRule);
    const nextCurrencyBook = pricingFor(presetRule, currency);
    if (!nextCurrencyBook) return clonePricingRule(existing);
    return {
      ...clonePricingRule(existing),
      mode: presetRule.mode,
      schedule: clonePeakSchedule(presetRule.schedule),
      [currency === "CNY" ? "cny" : "usd"]: {
        fixed: { ...nextCurrencyBook.fixed },
        peak: { ...nextCurrencyBook.peak },
        off_peak: { ...nextCurrencyBook.off_peak },
      },
    };
  };

  const applySinglePreset = async (item: PricingListItem) => {
    if (!item.presetRule) return;
    try {
      setSaving(true);
      const next = buildMergedRule(item.name, item.presetRule);
      if (await appStore.updatePricingSettings(item.name, next)) {
        await cleanupLegacyKeys(item.legacyKeys);
        message(t("已应用 {name} 参考定价", { name: item.name }));
      } else {
        message.error(appStore.getSnapshot().error ?? t("保存失败"));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const applyZeroPrice = async (item: PricingListItem) => {
    try {
      setSaving(true);
      const zero = {
        input_per_million: 0,
        output_per_million: 0,
        cache_read_per_million: 0,
        cache_write_per_million: 0,
      };
      const zeroBook = { fixed: { ...zero }, peak: { ...zero }, off_peak: { ...zero } };
      const next: ModelTokenPricing = {
        mode: "fixed",
        cny: { fixed: { ...zero }, peak: { ...zero }, off_peak: { ...zero } },
        usd: zeroBook,
        schedule: clonePeakSchedule(DEFAULT_PEAK_SCHEDULE),
        source: "manual",
        locked: true,
      };
      if (await appStore.updatePricingSettings(item.name, next)) {
        await cleanupLegacyKeys(item.legacyKeys);
        message(t("已将 {name} 设为 0 并锁定", { name: item.name }));
      } else {
        message.error(appStore.getSnapshot().error ?? t("保存失败"));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const saveEditor = async () => {
    if (!editor) return;
    const targetName = editor.modelName.trim();
    if (!targetName) {
      message.error(t("请填写模型名称"));
      return;
    }
    try {
      setSaving(true);
      const resolved = resolvePricingRule(targetName, catalog, pricing.models);
      const next = toSettings(editor.draft, resolved.rule ?? emptyRule(), currency);
      if (await appStore.updatePricingSettings(targetName, next)) {
        await cleanupLegacyKeys(resolved.legacyKeys);
        setEditor(null);
        message(t("定价设置已保存"));
      } else {
        message.error(appStore.getSnapshot().error ?? t("保存失败"));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const confirmRemoveRule = async () => {
    if (!removeTarget) return;
    const target = removeTarget;
    setRemoveTarget(null);
    try {
      setSaving(true);
      const keysToRemove = [
        ...(Object.hasOwn(pricing.models, target.name) ? [target.name] : []),
        ...target.legacyKeys.filter(key => Object.hasOwn(pricing.models, key)),
      ];
      let ok = true;
      for (const key of keysToRemove) {
        if (!(await appStore.removePricingSettings(key))) {
          ok = false;
          break;
        }
      }
      if (ok) {
        message(t("已移除此模型定价，相关用量将不再计入费用估算"));
      } else {
        message.error(appStore.getSnapshot().error ?? t("保存失败"));
      }
    } finally {
      setSaving(false);
    }
  };

  const editorResolved = editor
    ? resolvePricingRule(editor.modelName.trim(), catalog, pricing.models)
    : null;
  const editorPreset = editor
    ? PRESET_PRICING_MAP.get(editor.modelName.trim())
    : undefined;
  const editorVendor = editor
    ? editorPreset?.vendorGroup
      ? resolveVendorGroupIcon(editorPreset.vendorGroup)
      : resolveModelVendorIcon({ model_id: editor.modelName.trim() })
    : null;
  const editorPresetBook = editorPreset ? pricingFor(editorPreset.rule, currency) : null;
  const editorHasPeakPeriod = editor
    ? editor.draft.schedule.weekdays.length > 0 && editor.draft.schedule.peak_windows.length > 0
    : false;
  const editorScheduleSummary = editor
    ? formatPeakScheduleSummary(editor.draft.schedule)
    : "";

  const headerActions = (
    <div className={styles.actionGroup}>
      <button
        type="button"
        className={styles.ratePill}
        data-origin={exchangeRate.origin}
        title={t("点击设置 USD / CNY 参考汇率（自动每日获取或手动固定）")}
        onClick={() => setRateModalOpen(true)}
      >
        <span className={styles.rateDot} aria-hidden="true" />
        <span className={styles.rateText}>
          {`1 USD = ${formatExchangeRate(exchangeRate.rate, 2)} CNY`}
        </span>
      </button>
      <CurrencySwitch />
      <Button size="small" disabled={saving || syncLoading} onClick={() => void openPricingSync()}>
        <Icon icon={refreshIcon} size="0.95em" className={syncLoading ? controls.spin : undefined} />
        <span>{syncLoading ? t("拉取中…") : t("同步 models.dev")}</span>
      </Button>
      {pricingLoaded && missingPresetsInCurrency.length > 0 && (
        <Button size="small" disabled={saving} onClick={() => void applyBatchPresets(missingPresetsInCurrency)}>
          {t("一键应用参考价 ({count})", { count: missingPresetsInCurrency.length })}
        </Button>
      )}
      <Button variant="primary" size="small" disabled={saving} onClick={openCreateModal}>
        <Icon icon={addIcon} size="1em" />
        <span>{t("添加模型定价")}</span>
      </Button>
    </div>
  );

  return (
    <>
      {syncPreview && (
        <ExternalPricingSyncModal
          preview={syncPreview}
          currency={currency}
          busy={saving}
          onClose={() => setSyncPreview(null)}
          onApply={items => void applyPricingSync(items)}
        />
      )}
      <ConfirmDialog
        open={removeTarget !== null}
        destructive
        title={t("移除模型定价？")}
        cancelLabel={t("取消")}
        confirmLabel={t("移除")}
        busy={saving}
        onCancel={() => setRemoveTarget(null)}
        onConfirm={() => void confirmRemoveRule()}
      >
        <p>
          {t("确定移除 {name} 在所有币种下的单价配置吗？移除后相关用量将不再计入费用估算。", {
            name: removeTarget?.name ?? "",
          })}
        </p>
      </ConfirmDialog>

      <Modal
        open={editor !== null}
        wide
        busy={saving}
        title={editor?.mode === "create" ? t("添加模型定价") : t("编辑模型定价")}
        submitLabel={saving ? t("保存中…") : t("保存定价")}
        submitDisabled={saving || !editor?.modelName.trim()}
        onClose={() => !saving && setEditor(null)}
        onSubmit={() => void saveEditor()}
      >
        {editor && (
          <div className={styles.modalBody}>
            {editor.mode === "create" ? (
              <>
                <FormField label={t("模型名称（Model ID）")}>
                  <TextInput
                    placeholder={t("例如 deepseek-v4-pro、glm-5.4、kimi-k3")}
                    value={editor.modelName}
                    onChange={event => setEditor({ ...editor, modelName: event.target.value })}
                  />
                </FormField>
                <div className={styles.presetSuggestions}>
                  <div className={styles.presetHeaderRow}>
                    <span className={styles.subLabel}>{t("常用参考模型（按供应商选择并填入参考价）：")}</span>
                    {activePresetGroup && (
                      <span className={styles.presetCountHint}>
                        {t("共 {count} 个", { count: presetGroups.reduce((sum, g) => sum + g.items.length, 0) })}
                      </span>
                    )}
                  </div>
                  <div className={styles.presetPicker}>
                    <div className={styles.presetVendorList} role="tablist" aria-label={t("参考模型供应商")}>
                      {presetGroups.map(group => {
                        const iconMeta = resolveVendorGroupIcon(group.group);
                        const selected = activePresetGroup?.group === group.group;
                        return (
                          <button
                            key={group.group}
                            type="button"
                            role="tab"
                            aria-selected={selected}
                            className={styles.presetVendorItem}
                            data-active={selected || undefined}
                            onClick={() => setPresetVendor(group.group)}
                          >
                            <span className={styles.presetVendorIcon} aria-hidden="true">
                              <Icon icon={iconMeta.icon} src={iconMeta.src} size="1em" />
                            </span>
                            <span className={styles.presetVendorName}>{group.label}</span>
                            <span className={styles.presetVendorCount}>{group.items.length}</span>
                          </button>
                        );
                      })}
                    </div>
                    <div className={styles.presetModelPane}>
                      {activePresetGroup && (
                        <div className={styles.suggestionChips}>
                          {activePresetGroup.items.map(preset => (
                            <button
                              key={preset.modelId}
                              type="button"
                              className={styles.quickChip}
                              data-active={editor.modelName.trim() === preset.modelId || undefined}
                              onClick={() => fillPresetIntoCreate(preset.modelId)}
                            >
                              {preset.modelId}
                            </button>
                          ))}
                        </div>
                      )}
                    </div>
                  </div>
                </div>
              </>
            ) : (
              <div className={styles.editingTarget}>
                <span className={styles.vendorBadge} data-tile={editorVendor?.tile || undefined} aria-hidden="true">
                  <Icon icon={editorVendor?.icon} src={editorVendor?.src} size={editorVendor?.tile ? "100%" : "1.2em"} />
                </span>
                <div className={styles.modelInfo}>
                  <strong className={styles.modelName}>{editor.modelName}</strong>
                  {editorResolved?.inheritedLegacyKey && (
                    <span className={styles.modelSub}>
                      {t("当前沿用旧版按渠道保存的单价；保存后将统一转为按模型名称生效。")}
                    </span>
                  )}
                </div>
                {editorPreset && editorPresetBook && (
                  <Button
                    size="small"
                    className={styles.fillPresetBtn}
                    onClick={() =>
                      setEditor({
                        ...editor,
                        draft: toDraft(clonePricingRule(editorPreset.rule), currency),
                      })
                    }
                  >
                    {t("填入参考价")}
                  </Button>
                )}
              </div>
            )}

            <FormField label={t("计价方式")}>
              <Select
                value={editor.draft.mode}
                options={[
                  { value: "fixed", label: t("全时段固定单价") },
                  { value: "peak_off_peak", label: t("高峰 / 低谷分别计价") },
                ]}
                ariaLabel={t("计价方式")}
                onChange={value =>
                  setEditor({
                    ...editor,
                    draft: { ...editor.draft, mode: value as PricingMode },
                  })
                }
              />
            </FormField>

            {editor.draft.mode === "fixed" ? (
              <PriceFields
                draft={editor.draft.fixed}
                unit={unit}
                onChange={fixed => setEditor({ ...editor, draft: { ...editor.draft, fixed } })}
              />
            ) : (
              <>
                <PeakScheduleEditor
                  schedule={editor.draft.schedule}
                  onChange={schedule => setEditor({ ...editor, draft: { ...editor.draft, schedule } })}
                />
                <div className={styles.periodGroup}>
                  <span className={styles.sectionTitle}>{t("高峰时段单价")}</span>
                  <PriceFields
                    draft={editor.draft.peak}
                    unit={unit}
                    onChange={peak => setEditor({ ...editor, draft: { ...editor.draft, peak } })}
                  />
                </div>
                <div className={styles.periodGroup}>
                  <span className={styles.sectionTitle}>{t("低谷时段单价")}</span>
                  <PriceFields
                    draft={editor.draft.offPeak}
                    unit={unit}
                    onChange={offPeak => setEditor({ ...editor, draft: { ...editor.draft, offPeak } })}
                  />
                </div>
                <span className={styles.rule}>
                  {editorHasPeakPeriod
                    ? t("规则：按中国东八区（UTC+8）计算，{summary} 为高峰期，其余时段为低谷期；两段单价分别填写。", { summary: editorScheduleSummary })
                    : t("规则：当前未配置高峰时段（按中国东八区 UTC+8 计算），全天均按低谷单价计价。")}
                </span>
              </>
            )}
            <div className={styles.switchCard}>
              <div className={styles.switchRow}>
                <div className={styles.switchCopy}>
                  <span className={styles.switchTitle}>{t("锁定手动定价")}</span>
                  <span className={styles.switchDesc}>
                    {editor.draft.mode === "peak_off_peak"
                      ? t("开启后避免外部同步覆盖；峰谷模式本身已自动受保护，同步 models.dev 不会覆盖此规则。")
                      : t("开启后，同步 models.dev 参考价时不会覆盖此模型的单价。")}
                  </span>
                </div>
                <Switch
                  checked={editor.draft.locked}
                  label={t("锁定手动定价")}
                  onChange={locked => setEditor({ ...editor, draft: { ...editor.draft, locked } })}
                />
              </div>
            </div>
          </div>
        )}
      </Modal>

      <ExchangeRateModal open={rateModalOpen} onClose={() => setRateModalOpen(false)} />

      <TitledCard
        title={t("模型定价")}
        description={t("按模型名称统一定价估算费用")}
        action={headerActions}
      >
        <div className={styles.content}>
          {!pricingLoaded ? (
            <div className={styles.emptyState}>
              <span>{t("正在加载…")}</span>
            </div>
          ) : (
            <>
              <div className={styles.introBar}>
                <span className={styles.rule}>
                  {t("按供应商分类折叠；单币种填写时自动按 1 USD = {rate} CNY 实时折算，可在右上角调整汇率或切换币种。", { rate: formatExchangeRate(exchangeRate.rate) })}
                </span>
                <span className={styles.currencyTag}>
                  {t("计价单位：{unit} / 百万 Tokens", { unit })}
                </span>
              </div>

              <div className={[toolbar.bar, styles.filterBar].join(" ")}>
                <SearchInput
                  className={styles.searchInput}
                  value={query}
                  ariaLabel={t("筛选模型定价")}
                  placeholder={t("搜模型名称或供应商…")}
                  onValueChange={setQuery}
                />
                <div className={styles.actionGroup}>
                  <div className={styles.filterGroup} role="group" aria-label={t("按定价状态筛选")}>
                    <button
                      type="button"
                      className={styles.filterPill}
                      aria-pressed={statusFilter === "all"}
                      onClick={() => setStatusFilter("all")}
                    >
                      {t("全部 ({count})", { count: counts.all })}
                    </button>
                    <button
                      type="button"
                      className={styles.filterPill}
                      aria-pressed={statusFilter === "active"}
                      onClick={() => setStatusFilter("active")}
                    >
                      {t("生效中 ({count})", { count: counts.active })}
                    </button>
                    <button
                      type="button"
                      className={styles.filterPill}
                      aria-pressed={statusFilter === "unconfigured"}
                      onClick={() => setStatusFilter("unconfigured")}
                    >
                      {t("待配置 ({count})", { count: counts.unconfigured })}
                    </button>
                  </div>
                  {groupedItems.length > 0 && !query.trim() && (
                    <Button size="small" onClick={toggleAllGroups}>
                      {allExpanded ? t("全部折叠") : t("全部展开")}
                    </Button>
                  )}
                </div>
              </div>

              <div className={styles.groupList}>
                {groupedItems.length === 0 ? (
                  <div className={styles.emptyState}>
                    <span>{t("没有符合条件的模型")}</span>
                    {(query || statusFilter !== "all") && (
                      <Button
                        size="small"
                        onClick={() => {
                          setQuery("");
                          setStatusFilter("all");
                        }}
                      >
                        {t("重置筛选")}
                      </Button>
                    )}
                  </div>
                ) : (
                  groupedItems.map(({ group, items }) => (
                    <VendorPricingGroup
                      key={group}
                      vendorGroup={group}
                      items={items}
                      expanded={Boolean(query.trim()) || expandedGroups.has(group)}
                      currency={currency}
                      unit={unit}
                      nowMs={nowMs}
                      busy={saving}
                      observedSources={observedSources}
                      onToggle={() => toggleGroup(group)}
                      onApplyGroupPresets={targets => void applyBatchPresets(targets)}
                      onApplyPreset={target => void applySinglePreset(target)}
                      onSetZero={target => void applyZeroPrice(target)}
                      onEdit={openEditModal}
                      onRemove={setRemoveTarget}
                    />
                  ))
                )}
              </div>
            </>
          )}
        </div>
      </TitledCard>
    </>
  );
}
