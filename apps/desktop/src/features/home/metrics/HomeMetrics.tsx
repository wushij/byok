import type { ReactNode } from "react";
import type { PricingEstimate } from "./peakOffPeakPricing";
import { formatCompactInteger, formatInteger } from "../../../shared/utils/numberFormat";
import { useAppStore } from "../../../shared/store/appStore";
import { Icon } from "../../../shared/ui/Icon";
import { CountingNumber } from "../../../shared/ui/CountingNumber";
import { ProgressRing } from "../../../shared/ui/ProgressRing";
import { Sparkline } from "../../../shared/ui/Sparkline";
import { StatTile } from "../../../shared/ui/StatTile";
import { useTooltip, type TooltipAnchor } from "../../../shared/ui/Tooltip";
import { informationOutlineIcon } from "../../../shared/ui/icons";
import { useDisplayCurrency } from "../../../shared/ui/CurrencySwitch";
import { formatCost, formatMoney } from "./tokenCost";
import type { BucketStat } from "../overview/overviewStats";
import styles from "./HomeMetrics.module.scss";

export type HomeMetricsData = {
  llmCalls: number;
  successfulCalls: number;
  failedCalls: number;
  tokenUsage: number;
  promptTokens: number;
  cacheReadTokens: number;
  cacheWriteTokens: number;
};

function formatMetricValue(value: number) {
  const full = formatInteger(value);
  const compact = formatCompactInteger(value);
  return full === compact ? full : `${full} (${compact})`;
}

function formatRate(value: number | null) {
  return value === null ? t("暂无数据") : `${(Math.max(0, Math.min(1, value)) * 100).toFixed(2)}%`;
}

function calculateRate(numerator: number, denominator: number) {
  return denominator > 0 ? numerator / denominator : null;
}

function elementAnchor(element: HTMLElement): TooltipAnchor {
  return {
    contextElement: element,
    getBoundingClientRect: () => element.getBoundingClientRect(),
  };
}

function InfoTooltip({ content }: { content: ReactNode }) {
  const { show, hide } = useTooltip();

  return <button
    type="button"
    className={styles.info}
    aria-label={t("查看说明")}
    onMouseEnter={(event) => show(elementAnchor(event.currentTarget), undefined, <div className={styles.tooltipText}>{content}</div>)}
    onMouseLeave={hide}
    onFocus={(event) => show(elementAnchor(event.currentTarget), undefined, <div className={styles.tooltipText}>{content}</div>)}
    onBlur={hide}
  ><Icon icon={informationOutlineIcon} size="1.1em" /></button>;
}

/**
 * 首页的四个结论。
 *
 * 每个数字都配一条趋势线：图上的分桶数据本来就有，只是以前只有总和被取走，
 * 于是「这个月比上个月多吗」这种问题在界面上无迹可寻。
 */
export function HomeMetrics({ data, stats, callCounts, estimate = null, pricingFailure = null, refreshVersion = 0, onOpenPricing }: {
  data: HomeMetricsData;
  stats: BucketStat[];
  callCounts: number[];
  /** Shared model-aware estimate also supplies the trend and model rows. */
  estimate?: PricingEstimate | null;
  /** Why there is no estimate: "range" (客户端区间上限) / "read" (读取失败)，null 表示正常。 */
  pricingFailure?: "range" | "read" | null;
  refreshVersion?: number;
  /** 点击引导提示跳转到设置页的「模型定价」。 */
  onOpenPricing?: () => void;
}) {
  const { developerMode } = useAppStore();
  // 支持全局手动切换 CNY / USD（缺省跟随界面语言，按 1 USD = 6.7 CNY 折算）。
  const currency = useDisplayCurrency();
  const inputTokens = Math.max(0, data.promptTokens - data.cacheReadTokens - data.cacheWriteTokens);
  const outputTokens = Math.max(0, data.tokenUsage - data.promptTokens);
  const defaultCacheHitRate = calculateRate(data.cacheReadTokens, data.cacheReadTokens + inputTokens);
  const cacheReuseRate = calculateRate(
    data.cacheReadTokens,
    data.cacheReadTokens + data.cacheWriteTokens + inputTokens,
  );
  const successfulCallRate = calculateRate(data.successfulCalls, data.llmCalls);

  const activeModels = estimate?.models.filter(row => row.tokens > 0) ?? [];
  const pricedModels = activeModels
    .filter(row => row.priced && row.cost !== undefined)
    .sort((left, right) => (right.cost! - left.cost!) || (right.tokens - left.tokens));
  // 与 pricingModels.ts 的 observedSkip 对齐：占位符无法单独配置单价，不再在提示里误导用户去定价。
  const ignoredUnpriced = new Set(["unknown", "cursor", "antigravity"]);
  const unpricedModels = activeModels.filter(
    row => (!row.priced || row.cost === undefined) && !ignoredUnpriced.has(row.label.trim().toLowerCase()),
  );
  const totalCost = estimate?.total ?? 0;
  const cacheCost = estimate?.cacheRead ?? 0;
  const pricingAction = onOpenPricing
    ? <button type="button" className={styles.pricingLink} onClick={onOpenPricing}>{t("去定价")}</button>
    : <span>{t("前往设置定价")}</span>;
  // 标题用「价值估算」，不提供系统默认价：未配置的模型不计入金额，并明确提示前往设置配置单价。
  const costLabel = t("价值估算");
  const costValue = pricingFailure
    ? t("估算不可用")
    : !estimate
      ? t("计算中…")
      : activeModels.length === 0
        ? t("暂无数据")
        : pricedModels.length === 0
          ? t("未定价")
          : formatCost(totalCost, currency);
  const costHint: ReactNode = pricingFailure === "range"
    ? t("所选范围超过 660 天，未生成费用估算")
    : pricingFailure
      ? t("用量读取失败，未生成费用估算")
      : !estimate
        ? t("正在按模型读取用量")
        : activeModels.length === 0
          ? t("当前范围内暂无模型用量")
          : pricedModels.length === 0
            ? <>{t("如需统计费用，请前往设置配置单价")}{onOpenPricing ? pricingAction : null}</>
            : unpricedModels.length > 0
              ? <>{t("已统计 {priced} 个模型 · {unpriced} 个未定价", {
                priced: pricedModels.length,
                unpriced: unpricedModels.length,
              })}{pricingAction}</>
              : t("缓存读取 {cost}", { cost: formatCost(cacheCost, currency) });

  const cacheTooltip = developerMode
    ? [
      t("当前：{rate}", { rate: formatRate(defaultCacheHitRate) }),
      t("公式：缓存读取 /（缓存读取 + 非缓存输入）"),
      t("默认 {defaultRate} / 计入创建 {reuseRate}", {
        defaultRate: formatRate(defaultCacheHitRate),
        reuseRate: formatRate(cacheReuseRate),
      }),
    ].join("\n")
    // 关闭开发者模式时只留一句人话：口径与公式是排查用的，不是日常数字。
    : t("当前：{rate}", { rate: formatRate(defaultCacheHitRate) });
  const callsTooltip = [
    t("按历史 LLM 调用记录汇总，进行中的调用不计入。"),
    "",
    t("总调用：{count}", { count: formatMetricValue(data.llmCalls) }),
    t("成功调用：{count}", { count: formatMetricValue(data.successfulCalls) }),
    t("异常调用：{count}", { count: formatMetricValue(data.failedCalls) }),
    t("成功占比：{rate}", { rate: formatRate(successfulCallRate) }),
  ].join("\n");
  const tokensTooltip = [
    t("总请求 Token 包含提示词和模型输出。"),
    "",
    t("总请求：{tokens}", { tokens: formatMetricValue(data.tokenUsage) }),
    t("提示词：{tokens}", { tokens: formatMetricValue(data.promptTokens) }),
    t("输出推算：{tokens}", { tokens: formatMetricValue(outputTokens) }),
    t("非缓存输入：{tokens}", { tokens: formatMetricValue(inputTokens) }),
    t("缓存读取：{tokens}", { tokens: formatMetricValue(data.cacheReadTokens) }),
    t("缓存写入：{tokens}", { tokens: formatMetricValue(data.cacheWriteTokens) }),
    "",
    t("缓存读写已计入提示词侧统计。"),
  ].join("\n");
  const costTooltip = [
    t("仅按已配置当前币种单价的模型估算并汇总。"),
    ...pricedModels.map(row => `${row.label}: ${formatCost(row.cost!, currency)}`),
    ...(unpricedModels.length > 0
      ? [
          t("未定价模型（{count} 个，未计入）：{models}", {
            count: unpricedModels.length,
            models: unpricedModels.map(row => row.label).join("、"),
          }),
          t("如需查看费用，请前往「计价 → 模型定价」配置单价。"),
        ]
      : []),
    ...(developerMode && estimate && pricedModels.length > 0 ? [
      t("输入估算：{cost}", { cost: formatMoney(estimate.input, currency) }),
      t("输出估算：{cost}", { cost: formatMoney(estimate.output, currency) }),
      t("缓存读取估算：{cost}", { cost: formatMoney(estimate.cacheRead, currency) }),
      ...((estimate.cacheWrite ?? 0) > 0
        ? [t("缓存写入估算：{cost}", { cost: formatMoney(estimate.cacheWrite ?? 0, currency) })]
        : []),
    ] : []),
    ...(developerMode && estimate && !pricingFailure
      ? []
      : pricingFailure || !estimate || (activeModels.length > 0 && unpricedModels.length === 0)
        ? [costHint]
        : []),
    t("已计入金额：{cost}", { cost: pricedModels.length > 0 ? formatCost(totalCost, currency) : t("未定价") }),
    t("修改单价会重新估算历史用量；这里不是服务商账单。"),
  ].map((line, index) => <div key={index}>{line}</div>);

  const trend = (values: number[]) => values.length < 2 ? undefined : values;
  const tokenTrend = trend(stats.map((stat) => stat.totalTokens));
  const costTrend = estimate && pricedModels.length > 0 ? trend(stats.map(stat => stat.cost)) : undefined;
  const callTrend = trend(callCounts);

  return <section className={styles.root} aria-label={t("调用统计")}>
    <StatTile
      label={t("缓存命中率")}
      info={<InfoTooltip content={cacheTooltip} />}
      value={defaultCacheHitRate === null
        ? t("暂无数据")
        : <CountingNumber value={Math.max(0, Math.min(1, defaultCacheHitRate)) * 100} format={(n) => `${n.toFixed(2)}%`} />}
      hint={defaultCacheHitRate === null ? t("暂无缓存命中记录") : t("缓存读取 {tokens} Token", { tokens: formatCompactInteger(data.cacheReadTokens) })}
      visualPosition="right"
      visual={<ProgressRing
        value={defaultCacheHitRate ?? 0}
        size={62}
        thickness={6}
        tone={defaultCacheHitRate === null ? "idle" : defaultCacheHitRate >= 0.5 ? "ok" : defaultCacheHitRate > 0 ? "warn" : "bad"}
        animationKey={refreshVersion}
        ariaLabel={t("缓存命中率 {rate}", { rate: formatRate(defaultCacheHitRate) })}
      >{defaultCacheHitRate === null ? <span className={styles.ringEmpty} aria-hidden="true">—</span> : null}</ProgressRing>}
    />
    <StatTile
      label={t("LLM 调用")}
      info={<InfoTooltip content={callsTooltip} />}
      value={<CountingNumber value={data.llmCalls} format={(n) => formatCompactInteger(Math.round(n))} />}
      title={formatInteger(data.llmCalls)}
      hint={t("成功 {successful} / 异常 {failed}", {
        successful: formatCompactInteger(data.successfulCalls),
        failed: formatCompactInteger(data.failedCalls),
      })}
      visual={callTrend && <Sparkline values={callTrend} tone="accent" ariaLabel={t("调用次数趋势")} />}
    />
    <StatTile
      label={t("Token 消耗")}
      info={<InfoTooltip content={tokensTooltip} />}
      value={<CountingNumber value={data.tokenUsage} format={(n) => formatCompactInteger(Math.round(n))} />}
      title={formatInteger(data.tokenUsage)}
      hint={t("提示词 {prompt} · 输出 {output}", {
        prompt: formatCompactInteger(data.promptTokens),
        output: formatCompactInteger(outputTokens),
      })}
      visual={tokenTrend && <Sparkline values={tokenTrend} tone="accent" ariaLabel={t("Token 用量趋势")} />}
    />
    <StatTile
      label={costLabel}
      info={<InfoTooltip content={costTooltip} />}
      value={costValue}
      hint={costHint}
      visual={costTrend && <Sparkline values={costTrend} tone="warn" ariaLabel={t("费用趋势")} />}
    />
  </section>;
}
