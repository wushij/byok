import { Button } from "../../../shared/ui/Button";
import { Icon } from "../../../shared/ui/Icon";
import controls from "../../../shared/ui/Controls.module.scss";
import {
  checkIcon,
  chevronRightIcon,
  editIcon,
  trashIcon,
} from "../../../shared/ui/icons";
import {
  clonePeakSchedule,
  formatPeakWindowLabel,
  formatWeekdaysSummary,
  pricingPeriodAt,
} from "../../home/metrics/peakOffPeakPricing";
import {
  formatPrice,
  isConvertedPricing,
  pricingFor,
  type Currency,
} from "../../home/metrics/tokenCost";
import type { PricingListItem } from "../pricingModels";
import { vendorGroupLabel } from "../presetPricing";
import { resolveVendorGroupIcon } from "../../../shared/utils/modelFamilyIcon";
import styles from "./VendorPricingGroup.module.scss";

function formatRate(price: number | undefined, unit: string): string {
  if (price === undefined || !Number.isFinite(price)) return "—";
  return `${unit}${formatPrice(price)}`;
}

export function VendorPricingGroup({
  vendorGroup,
  items,
  expanded,
  currency,
  unit,
  nowMs,
  busy,
  observedSources,
  onToggle,
  onApplyGroupPresets,
  onApplyPreset,
  onSetZero,
  onEdit,
  onRemove,
}: {
  vendorGroup: string;
  items: PricingListItem[];
  expanded: boolean;
  currency: Currency;
  unit: string;
  nowMs: number;
  busy: boolean;
  observedSources: Map<string, string[]>;
  onToggle: () => void;
  onApplyGroupPresets: (items: PricingListItem[]) => void;
  onApplyPreset: (item: PricingListItem) => void;
  onSetZero: (item: PricingListItem) => void;
  onEdit: (item: PricingListItem) => void;
  onRemove: (item: PricingListItem) => void;
}) {
  const activeCount = items.filter(item => (item.rule && pricingFor(item.rule, currency)) || item.isAutoFree).length;
  const unconfiguredCount = items.length - activeCount;
  const applicablePresets = items.filter(item => {
    if (!item.presetRule || !pricingFor(item.presetRule, currency)) return false;
    return !(item.rule && pricingFor(item.rule, currency));
  });
  const groupIcon = resolveVendorGroupIcon(vendorGroup);

  return (
    <div className={styles.group} data-expanded={expanded || undefined}>
      <div className={styles.header}>
        <button
          type="button"
          className={styles.trigger}
          aria-expanded={expanded}
          onClick={onToggle}
        >
          <Icon
            icon={chevronRightIcon}
            size="1.1em"
            className={styles.chevron}
            data-open={expanded || undefined}
          />
          <span className={styles.vendorBadge} data-tile={groupIcon.tile || undefined} aria-hidden="true">
            <Icon icon={groupIcon.icon} src={groupIcon.src} size={groupIcon.tile ? "100%" : "1.1em"} />
          </span>
          <span className={styles.vendorTitle}>{vendorGroupLabel(vendorGroup)}</span>
          <span className={styles.countPill} data-tone={activeCount > 0 ? "ok" : "idle"}>
            {t("已定价 {active} / {total}", { active: activeCount, total: items.length })}
          </span>
          {unconfiguredCount > 0 && (
            <span className={styles.countPill} data-tone="warn">
              {t("未定价 {count}", { count: unconfiguredCount })}
            </span>
          )}
        </button>

        {applicablePresets.length > 0 && (
          <Button
            size="small"
            disabled={busy}
            onClick={() => onApplyGroupPresets(applicablePresets)}
          >
            <Icon icon={checkIcon} size="0.9em" />
            <span>{t("应用本组（{count}）", { count: applicablePresets.length })}</span>
          </Button>
        )}
      </div>

      {expanded && (
        <div className={styles.tableWrap}>
          <div className={styles.table}>
            <div className={styles.head}>
              <span>{t("模型")}</span>
              <span>{t("输入/M")}</span>
              <span>{t("输出/M")}</span>
              <span>{t("缓存读/M")}</span>
              <span>{t("缓存写/M")}</span>
              <span>{t("时段与来源")}</span>
              <span>{t("状态")}</span>
              <span className={styles.actionsHead}>{t("操作")}</span>
            </div>

            {items.map(item => {
              const savedBook = item.rule ? pricingFor(item.rule, currency) : null;
              const presetBook = item.presetRule ? pricingFor(item.presetRule, currency) : null;
              const isAutoFree = !savedBook && Boolean(item.isAutoFree);
              const displayRule = savedBook ? item.rule : presetBook ? item.presetRule : item.rule;
              const displayBook = savedBook ?? presetBook ?? null;
              const isSaved = Boolean(savedBook);
              const isResolved = isSaved || isAutoFree;
              const converted = Boolean(displayRule && isConvertedPricing(displayRule, currency));
              const isPreview = !isSaved && !isAutoFree && Boolean(presetBook);
              const basePrice = displayBook
                ? displayRule?.mode === "peak_off_peak"
                  ? displayBook.off_peak
                  : displayBook.fixed
                : undefined;
              const livePeriod = displayRule?.mode === "peak_off_peak"
                ? pricingPeriodAt(nowMs, displayRule.schedule)
                : "fixed";
              const schedule = displayRule?.mode === "peak_off_peak"
                ? clonePeakSchedule(displayRule.schedule)
                : null;
              const extSources = observedSources.get(item.name);

              return (
                <div
                  key={item.name}
                  className={styles.row}
                  data-unconfigured={!isResolved || undefined}
                >
                  <div className={styles.modelCell}>
                    <span className={styles.modelName} title={item.name}>{item.name}</span>
                    {extSources && extSources.length > 0 && (
                      <span className={styles.sourceTag} title={extSources.join(", ")}>
                        {t("会话日志")}
                      </span>
                    )}
                    {item.rule?.locked && (
                      <span className={styles.lockTag} title={t("已锁定，参考价同步不会覆盖")}>
                        {t("锁定")}
                      </span>
                    )}
                  </div>

                  <span className={[styles.price, isPreview && styles.preview].filter(Boolean).join(" ")}>
                    {isAutoFree ? formatRate(0, unit) : formatRate(basePrice?.input_per_million, unit)}
                  </span>
                  <span className={[styles.price, isPreview && styles.preview].filter(Boolean).join(" ")}>
                    {isAutoFree ? formatRate(0, unit) : formatRate(basePrice?.output_per_million, unit)}
                  </span>
                  <span className={[styles.price, isPreview && styles.preview].filter(Boolean).join(" ")}>
                    {isAutoFree ? formatRate(0, unit) : formatRate(basePrice?.cache_read_per_million, unit)}
                  </span>
                  <span className={[styles.price, isPreview && styles.preview].filter(Boolean).join(" ")}>
                    {isAutoFree ? formatRate(0, unit) : formatRate(basePrice ? (basePrice.cache_write_per_million ?? 0) : undefined, unit)}
                  </span>

                  <div className={styles.schedule}>
                    {isAutoFree ? (
                      <span className={styles.muted}>{t("免费后缀 · 自动归零")}</span>
                    ) : item.inheritedParentKey ? (
                      <span className={styles.scheduleText} title={t("继承自 {parent}；编辑保存可独立覆盖", { parent: item.inheritedParentKey })}>
                        {t("继承自 {parent}", { parent: item.inheritedParentKey })}
                      </span>
                    ) : !displayRule || !displayBook ? (
                      <span className={styles.muted}>—</span>
                    ) : displayRule.mode === "peak_off_peak" && schedule && schedule.peak_windows.length > 0 ? (
                      <span className={styles.scheduleText}>
                        {formatPeakWindowLabel(schedule.peak_windows[0])} · {formatWeekdaysSummary(schedule.weekdays)}
                      </span>
                    ) : (
                      <span className={styles.muted}>
                        {converted ? t("全天 · 汇率折算") : t("全天同价")}
                      </span>
                    )}
                  </div>

                  <div className={styles.status}>
                    {isSaved ? (
                      <span className={styles.statusBadge} data-tone="ok">
                        {item.inheritedParentKey
                          ? livePeriod === "peak"
                            ? t("继承 · 峰")
                            : livePeriod === "off_peak"
                              ? t("继承 · 谷")
                              : t("已继承")
                          : livePeriod === "peak"
                            ? t("生效 · 峰")
                            : livePeriod === "off_peak"
                              ? t("生效 · 谷")
                              : converted
                                ? t("已折算")
                                : t("已定价")}
                      </span>
                    ) : isAutoFree ? (
                      <span className={styles.statusBadge} data-tone="ok">{t("免费")}</span>
                    ) : presetBook ? (
                      <span className={styles.statusBadge} data-tone="preset">{t("参考价")}</span>
                    ) : (
                      <span className={styles.statusBadge} data-tone="idle">{t("未定价")}</span>
                    )}
                  </div>

                  <div className={styles.actions}>
                    {!isSaved && presetBook && (
                      <Button size="small" disabled={busy} onClick={() => onApplyPreset(item)}>
                        {t("应用")}
                      </Button>
                    )}
                    {!isSaved && !isAutoFree && !presetBook && (
                      <Button size="small" disabled={busy} onClick={() => onSetZero(item)}>
                        {t("设为 0")}
                      </Button>
                    )}
                    <button
                      type="button"
                      className={controls.iconButton}
                      aria-label={t("编辑 {name} 定价", { name: item.name })}
                      disabled={busy}
                      onClick={() => onEdit(item)}
                    >
                      <Icon icon={editIcon} size="0.98em" />
                    </button>
                    {item.rule && !item.inheritedParentKey && (
                      <button
                        type="button"
                        className={[controls.iconButton, controls.danger].join(" ")}
                        aria-label={t("删除 {name} 定价", { name: item.name })}
                        disabled={busy}
                        onClick={() => onRemove(item)}
                      >
                        <Icon icon={trashIcon} size="0.98em" />
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        </div>
      )}
    </div>
  );
}
