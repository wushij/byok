import {
  ArrowRight,
  Boxes,
  ChartColumn,
  Clock3,
  Loader2,
  RotateCcw,
  SlidersHorizontal,
  WifiOff,
} from "lucide-react";
import type { OverviewRangePreset, QuickPreset } from "../overview/OverviewTimeRangeFilter";
import { Button } from "../../../shared/ui/Button";
import styles from "./UsageEmptyState.module.scss";

type QuickSwitchItem = {
  preset: Exclude<OverviewRangePreset, "custom">;
  label: string;
};

function quickSwitchOptions(preset: OverviewRangePreset, quick: QuickPreset | null): QuickSwitchItem[] {
  if (preset === "hour" || quick === "four-hours") {
    return [
      { preset: "today", label: t("查看今天") },
      { preset: "week", label: t("查看近 7 天") },
      { preset: "all", label: t("查看全部") },
    ];
  }
  if (preset === "today" || quick === "twenty-four-hours") {
    return [
      { preset: "week", label: t("查看近 7 天") },
      { preset: "all", label: t("查看全部") },
    ];
  }
  if (preset === "week" || preset === "month") {
    return [{ preset: "all", label: t("查看全部") }];
  }
  if (preset === "custom") {
    return [
      { preset: "today", label: t("查看今天") },
      { preset: "all", label: t("查看全部") },
    ];
  }
  return [];
}

/**
 * 「Token 用量」图表区在离线、加载、未配模型或当前筛选无记录时的横向空态面板。
 *
 * 保持与正文卡片一致的紧凑水平布局：左侧双层现代徽章，中间清晰注明当前筛选与引导文案，
 * 右侧提供快捷切换胶囊按钮。
 */
export function UsageEmptyState({
  offline,
  modelsLoaded,
  hasModels,
  preset,
  quick,
  rangeLabel,
  modelFilterSummary,
  onSelectPreset,
  onClearModels,
  onRefresh,
  onNavigateModels,
  onNavigateTutorial,
}: {
  offline: boolean;
  modelsLoaded: boolean;
  hasModels: boolean;
  preset: OverviewRangePreset;
  quick: QuickPreset | null;
  rangeLabel: string;
  modelFilterSummary: string | null;
  onSelectPreset: (preset: Exclude<OverviewRangePreset, "custom">) => void;
  onClearModels: () => void;
  onRefresh: () => void;
  onNavigateModels: () => void;
  onNavigateTutorial: () => void;
}) {
  const mode = offline
    ? "offline"
    : !modelsLoaded
      ? "loading"
      : !hasModels
        ? "no-models"
        : "empty-range";

  const switches = mode === "empty-range" ? quickSwitchOptions(preset, quick) : [];

  const title = mode === "offline"
    ? t("本机管理服务未连接")
    : mode === "loading"
      ? t("正在读取用量数据…")
      : mode === "no-models"
        ? t("还没有配置任何模型")
        : modelFilterSummary !== null
          ? (preset === "all"
            ? t("所选模型还没有用量")
            : t("{range}内所选模型没有用量", { range: rangeLabel }))
          : (preset === "all"
            ? t("当前还没有用量记录")
            : t("{range}没有用量", { range: rangeLabel }));

  const description = mode === "offline"
    ? t("请先启动网关服务，再刷新查看用量统计。")
    : mode === "loading"
      ? t("正在汇总 {range} 的调用与 Token 消耗。", { range: rangeLabel })
      : mode === "no-models"
        ? t("先在模型库中添加一个可用模型，然后在客户端里发起对话。")
        : modelFilterSummary !== null
          ? t("在「{scope}」筛选条件下没有捕获到模型调用，可清除模型筛选或扩大时间范围。", {
            scope: `${rangeLabel} · ${modelFilterSummary}`,
          })
          : preset === "all"
            ? t("接好模型并在 Grok Build、Codex 或 Claude 中发起对话后，这里的堆叠柱状图会实时呈现。")
            : t("{range}内尚未捕获到调用记录；可直接切换更大的时间范围，或在客户端里发起一次对话。", {
              range: rangeLabel,
            });

  return (
    <div className={styles.root} data-mode={mode}>
      <div className={styles.main}>
        <div className={styles.emblemWrap} aria-hidden="true">
          <div className={styles.emblem}>
            {mode === "offline" && <WifiOff size={20} strokeWidth={1.85} />}
            {mode === "loading" && <Loader2 size={20} strokeWidth={1.85} className={styles.spinIcon} />}
            {mode === "no-models" && <Boxes size={20} strokeWidth={1.85} />}
            {mode === "empty-range" && <ChartColumn size={20} strokeWidth={1.9} />}
          </div>
          {mode === "empty-range" && (
            <span className={styles.subEmblem}>
              {modelFilterSummary
                ? <SlidersHorizontal size={10} strokeWidth={2.2} />
                : <Clock3 size={10} strokeWidth={2.2} />}
            </span>
          )}
        </div>

        <div className={styles.body}>
          <div className={styles.headlineRow}>
            <h3 className={styles.title}>{title}</h3>
            {mode === "empty-range" && (
              <span className={styles.scopePill}>
                <Clock3 size={11} strokeWidth={2} aria-hidden="true" />
                <span>{t("当前筛选：{scope}", { scope: rangeLabel })}</span>
                {modelFilterSummary && <span className={styles.scopeDivider} aria-hidden="true" />}
                {modelFilterSummary && (
                  <span className={styles.scopeModel}>
                    <SlidersHorizontal size={10} strokeWidth={2} aria-hidden="true" />
                    {modelFilterSummary}
                  </span>
                )}
              </span>
            )}
          </div>
          <p className={styles.description}>{description}</p>
        </div>
      </div>

      {mode === "offline" && (
        <div className={styles.actions}>
          <Button size="small" onClick={onRefresh}>
            <RotateCcw size={13} strokeWidth={1.9} />
            <span>{t("重试连接")}</span>
          </Button>
        </div>
      )}

      {mode === "no-models" && (
        <div className={styles.actions}>
          <Button size="small" variant="primary" onClick={onNavigateModels}>{t("前往模型库")}</Button>
          <Button size="small" onClick={onNavigateTutorial}>{t("查看使用教程")}</Button>
        </div>
      )}

      {mode === "empty-range" && (modelFilterSummary || switches.length > 0) && (
        <div className={styles.actions} aria-label={t("快捷切换筛选")}>
          {modelFilterSummary && (
            <button type="button" className={`${styles.quickChip} ${styles.quickPrimary}`} onClick={onClearModels}>
              <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
              <span>{t("清除模型筛选")}</span>
            </button>
          )}
          {switches.map((item, index) => (
            <button
              key={item.preset}
              type="button"
              className={`${styles.quickChip} ${!modelFilterSummary && index === 0 ? styles.quickPrimary : ""}`}
              onClick={() => onSelectPreset(item.preset)}
            >
              <span>{item.label}</span>
              <ArrowRight size={12} strokeWidth={1.9} aria-hidden="true" />
            </button>
          ))}
        </div>
      )}
    </div>
  );
}
