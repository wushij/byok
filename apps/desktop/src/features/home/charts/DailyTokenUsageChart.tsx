import type { EChartsCoreOption } from "echarts/core";
import { useMemo } from "react";
import type { TokenUsageGranularity } from "../../../shared/api";
import { useAppStoreSelector } from "../../../shared/store/appStore";
import { useI18n } from "../../../i18n/store";
import { formatCompactInteger } from "../../../shared/utils/numberFormat";
import { formatCost, type Currency } from "../metrics/tokenCost";
import { EChart } from "./EChart";
import { chartPalette } from "./chartTheme";
import styles from "./DailyTokenUsageChart.module.scss";

export type DailyTokenUsage = {
  bucketStartMs: number;
  inputTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
  outputTokens: number;
  /** 该时段已定价模型的估算费用；未算出或无定价时为 `null`。 */
  cost?: number | null;
};

type TooltipItem = {
  dataIndex: number;
};

/** 零用量的柱位只保留一条轻量基线，避免空日和高峰日显得一样满。 */
const EMPTY_BAR_RATIO = 0.012;

const seriesFocus = {
  emphasis: { focus: "none" },
} as const;

function colorMark(color: string): string {
  return `<span style="display:inline-block;width:8px;height:8px;margin-right:6px;border-radius:50%;background-color:${color};vertical-align:middle"></span>`;
}

/** 把 #rgb/#rrggbb 或 rgb(...) 颜色转换为指定不透明度的 rgba，供渐变柱体与指针底色使用。 */
function withAlpha(color: string, alpha: number): string {
  const trimmed = color.trim();
  if (trimmed.startsWith("#")) {
    const hex = trimmed.slice(1);
    const full = hex.length === 3
      ? hex.split("").map((ch) => ch + ch).join("")
      : hex.slice(0, 6);
    const num = Number.parseInt(full, 16);
    if (!Number.isNaN(num)) {
      const r = (num >> 16) & 255;
      const g = (num >> 8) & 255;
      const b = num & 255;
      return `rgba(${r}, ${g}, ${b}, ${alpha})`;
    }
  }
  const rgbMatch = trimmed.match(/^rgba?\(([^)]+)\)$/i);
  if (rgbMatch) {
    const parts = rgbMatch[1].split(",").map((part) => part.trim());
    if (parts.length >= 3) {
      return `rgba(${parts[0]}, ${parts[1]}, ${parts[2]}, ${alpha})`;
    }
  }
  return trimmed;
}

function barGradient(color: string) {
  return {
    type: "linear" as const,
    x: 0,
    y: 0,
    x2: 0,
    y2: 1,
    colorStops: [
      { offset: 0, color: withAlpha(color, 0.96) },
      { offset: 1, color: withAlpha(color, 0.78) },
    ],
  };
}

function pad(value: number) {
  return String(value).padStart(2, "0");
}

function formatDay(value: Date) {
  return `${value.getMonth() + 1}/${value.getDate()}`;
}

function totalTokens(day: DailyTokenUsage) {
  return day.inputTokens + day.cacheReadTokens + day.cacheWriteTokens + day.outputTokens;
}

/** 把纵轴上限规整到易读刻度，避免标签出现零碎小数。 */
function niceMaximum(value: number) {
  if (value <= 0) return 1;
  const magnitude = 10 ** Math.floor(Math.log10(value));
  const normalized = value / magnitude;
  const step = [1, 1.5, 2, 2.5, 3, 4, 5, 6, 8, 10].find((candidate) => normalized <= candidate) ?? 10;
  return step * magnitude;
}

export function DailyTokenUsageChart({
  data,
  granularity,
  currency = "CNY",
  onSelectBucket,
}: {
  data: DailyTokenUsage[];
  granularity: TokenUsageGranularity;
  currency?: Currency;
  /** 点击柱子可将首页时间范围收窄到该时段。 */
  onSelectBucket?: (bucketStartMs: number) => void;
}) {
  const { locale } = useI18n();
  const theme = useAppStoreSelector((state) => state.theme);
  const palette = useMemo(() => chartPalette(), [theme]);
  const seriesColors = {
    input: palette.input,
    cacheRead: palette.cacheRead,
    cacheWrite: palette.cacheWrite,
    output: palette.output,
  };
  const monthFormatter = useMemo(() => new Intl.DateTimeFormat(locale, { month: "short" }), [locale]);
  const maximumTotal = data.reduce((maximum, day) => Math.max(maximum, totalTokens(day)), 0);
  const axisMaximum = niceMaximum(maximumTotal);
  const emptyBarHeight = axisMaximum * EMPTY_BAR_RATIO;
  const nonZeroTotals = data.map(totalTokens).filter((total) => total !== 0);
  const averageLevel = nonZeroTotals.length === 0
    ? 0
    : nonZeroTotals.reduce((sum, total) => sum + total, 0) / nonZeroTotals.length;

  /** 只给每个柱子实际位于最顶端的非零色段加圆角，避免堆叠中段出现凹角。 */
  const topBandPerBucket = useMemo(() => data.map((day) => {
    const bands = [day.inputTokens, day.cacheReadTokens, day.cacheWriteTokens, day.outputTokens];
    for (let index = bands.length - 1; index >= 0; index -= 1) {
      if (bands[index] > 0) return index;
    }
    return -1;
  }), [data]);

  const topRadius = data.length > 40 ? 3.5 : 5;
  const pointerColor = withAlpha(palette.line, 0.08);
  const meanLineColor = withAlpha(palette.axis, 0.45);
  const clickable = Boolean(onSelectBucket);

  const option = useMemo<EChartsCoreOption>(() => {
    const stackedSeries = (
      [
        ["input", t("输入（非缓存）"), (day: DailyTokenUsage) => day.inputTokens],
        ["cacheRead", t("缓存输入"), (day: DailyTokenUsage) => day.cacheReadTokens],
        ["cacheWrite", t("缓存写入"), (day: DailyTokenUsage) => day.cacheWriteTokens],
        ["output", t("模型输出"), (day: DailyTokenUsage) => day.outputTokens],
      ] as const
    ).map(([key, name, pick], bandIndex) => ({
      name,
      type: "bar" as const,
      stack: "tokens",
      cursor: clickable ? "pointer" : "default",
      data: data.map((day, bucketIndex) => ({
        value: pick(day),
        itemStyle: topBandPerBucket[bucketIndex] === bandIndex ? { borderRadius: [topRadius, topRadius, 0, 0] } : undefined,
      })),
      barMaxWidth: 26,
      itemStyle: { color: barGradient(seriesColors[key]) },
      ...seriesFocus,
    }));

    return {
      animationDuration: 420,
      animationEasing: "cubicOut",
      grid: { top: 18, right: 12, bottom: 2, left: 4, containLabel: true },
      tooltip: {
        trigger: "axis",
        renderMode: "html",
        showDelay: 0,
        hideDelay: 0,
        transitionDuration: 0.08,
        enterable: false,
        confine: true,
        backgroundColor: "var(--vscode-editorHoverWidget-background)",
        borderColor: "var(--vscode-editorHoverWidget-border)",
        textStyle: { color: "var(--vscode-foreground)", fontFamily: "var(--oa-ui-font)" },
        extraCssText: "pointer-events: none; min-width: 200px; padding: 10px 12px; border-radius: var(--oa-radius-md); box-shadow: var(--oa-tooltip-shadow); font-size: var(--daily-token-tooltip-font-size); line-height: 1.55;",
        axisPointer: {
          type: "shadow",
          shadowStyle: { color: pointerColor },
        },
        formatter: (params: unknown) => {
          const first = (params as TooltipItem[])?.[0];
          const day = first ? data[first.dataIndex] : undefined;
          if (!day) return "";
          const total = totalTokens(day);
          const totalInput = day.inputTokens + day.cacheReadTokens + day.cacheWriteTokens;
          const cacheHitRate = totalInput > 0 ? (day.cacheReadTokens / totalInput) * 100 : null;
          const cacheTone = cacheHitRate === null
            ? "var(--vscode-descriptionForeground)"
            : cacheHitRate >= 50
              ? "var(--oa-ok)"
              : cacheHitRate > 0
                ? "var(--oa-warn)"
                : "var(--vscode-descriptionForeground)";
          const row = (color: string, label: string, value: number) => {
            const pct = total > 0 && value > 0 ? ` <span style="opacity:.65">(${((value / total) * 100).toFixed(0)}%)</span>` : "";
            return `<div style="display:flex;align-items:center;justify-content:space-between;gap:14px"><span>${colorMark(color)}${label}</span><span style="font-variant-numeric:tabular-nums;font-weight:500">${formatCompactInteger(value)}${pct}</span></div>`;
          };
          const metaRows: string[] = [];
          if (cacheHitRate !== null) {
            metaRows.push(
              `<div style="display:flex;align-items:center;justify-content:space-between;gap:14px"><span style="opacity:.82">${t("缓存命中率")}</span><span style="font-variant-numeric:tabular-nums;font-weight:600;color:${cacheTone}">${cacheHitRate.toFixed(1)}%</span></div>`,
            );
          }
          if (typeof day.cost === "number" && Number.isFinite(day.cost)) {
            metaRows.push(
              `<div style="display:flex;align-items:center;justify-content:space-between;gap:14px"><span style="opacity:.82">${t("估算费用")}</span><span style="font-variant-numeric:tabular-nums;font-weight:600;color:var(--oa-ok)">${formatCost(day.cost, currency)}</span></div>`,
            );
          }
          return [
            `<div style="font-weight:600;margin-bottom:2px">${formatTooltipTime(day.bucketStartMs, granularity, locale)}</div>`,
            `<div style="color:var(--vscode-descriptionForeground);padding-bottom:6px;margin-bottom:6px;border-bottom:1px solid var(--oa-border-subtle)">${t("总 Token：{tokens}", { tokens: `<strong style="font-weight:600;color:var(--vscode-foreground);font-variant-numeric:tabular-nums">${formatCompactInteger(total)}</strong>` })}</div>`,
            row(seriesColors.input, t("输入（非缓存）"), day.inputTokens),
            row(seriesColors.cacheRead, t("缓存输入"), day.cacheReadTokens),
            row(seriesColors.cacheWrite, t("缓存写入"), day.cacheWriteTokens),
            row(seriesColors.output, t("模型输出"), day.outputTokens),
            metaRows.length > 0
              ? `<div style="margin-top:6px;padding-top:6px;border-top:1px solid var(--oa-border-subtle)">${metaRows.join("")}</div>`
              : "",
          ].join("");
        },
      },
      animationDurationUpdate: 0,
      xAxis: {
        type: "category",
        data: data.map(({ bucketStartMs }) => bucketStartMs),
        axisTick: { show: false },
        axisLine: { lineStyle: { color: palette.grid } },
        axisLabel: {
          interval: "auto",
          hideOverlap: true,
          formatter: (_value: string, index: number) => formatAxisLabel(data[index].bucketStartMs, granularity, monthFormatter),
          color: palette.axis,
          fontFamily: "\"Segoe UI Variable Text\", \"Segoe UI\", \"Microsoft YaHei UI\", sans-serif",
          margin: 14,
        },
      },
      yAxis: {
        type: "value",
        min: 0,
        max: axisMaximum,
        splitNumber: 4,
        axisLine: { show: false },
        axisTick: { show: false },
        splitLine: { lineStyle: { color: palette.grid, type: "dashed" } },
        axisLabel: {
          color: palette.axis,
          fontFamily: "\"Segoe UI Variable Text\", \"Segoe UI\", \"Microsoft YaHei UI\", sans-serif",
          formatter: (value: number) => formatCompactInteger(value),
        },
      },
      series: [
        {
          name: t("无用量"),
          type: "bar",
          stack: "empty-placeholder",
          data: data.map((day) => totalTokens(day) === 0 ? emptyBarHeight : 0),
          barMaxWidth: 26,
          silent: true,
          z: 0,
          itemStyle: { color: palette.grid, borderRadius: 2 },
          emphasis: { disabled: true },
        },
        ...stackedSeries.map((series, bandIndex) => bandIndex === stackedSeries.length - 1 ? {
          ...series,
          barGap: "-100%",
          markLine: averageLevel > 0 ? {
            silent: true,
            symbol: "none",
            lineStyle: { color: meanLineColor, type: [4, 4], width: 1 },
            label: {
              show: true,
              position: "insideEndTop",
              formatter: t("均值"),
              color: palette.axis,
              fontSize: 10,
              padding: [0, 4, 2, 4],
            },
            data: [{ yAxis: averageLevel }],
          } : undefined,
        } : series),
      ],
    };
  }, [averageLevel, axisMaximum, clickable, currency, data, emptyBarHeight, granularity, locale, meanLineColor, monthFormatter, palette.axis, palette.grid, pointerColor, seriesColors.cacheRead, seriesColors.cacheWrite, seriesColors.input, seriesColors.output, theme, topBandPerBucket, topRadius]);

  return <div className={styles.root}>
    <EChart
      option={option}
      className={styles.chart}
      onClick={onSelectBucket ? (params) => {
        const index = (params as { dataIndex?: number }).dataIndex;
        if (typeof index === "number" && data[index]) onSelectBucket(data[index].bucketStartMs);
      } : undefined}
    />
    <ul className={styles.legend} aria-label={t("图例")}>
      <li><span className={styles.swatch} style={{ background: seriesColors.input }} />{t("输入（非缓存）")}</li>
      <li><span className={styles.swatch} style={{ background: seriesColors.cacheRead }} />{t("缓存输入")}</li>
      <li><span className={styles.swatch} style={{ background: seriesColors.cacheWrite }} />{t("缓存写入")}</li>
      <li><span className={styles.swatch} style={{ background: seriesColors.output }} />{t("模型输出")}</li>
      {onSelectBucket && <li className={styles.hint}>{t("点击柱子可放大到该时段")}</li>}
    </ul>
  </div>;
}

function formatAxisLabel(bucketStartMs: number, granularity: TokenUsageGranularity, monthFormatter: Intl.DateTimeFormat) {
  const value = new Date(bucketStartMs);
  if (granularity === "minute") return `${pad(value.getHours())}:${pad(value.getMinutes())}`;
  if (granularity === "hour") return `${pad(value.getHours())}:00`;
  if (value.getDate() === 1) return monthFormatter.format(value);
  return formatDay(value);
}

function formatTooltipTime(bucketStartMs: number, granularity: TokenUsageGranularity, locale: string) {
  const value = new Date(bucketStartMs);
  if (granularity === "day") {
    return new Intl.DateTimeFormat(locale, { month: "long", day: "numeric" }).format(value);
  }
  return new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(value);
}
