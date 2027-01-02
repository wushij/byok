import { useEffect, useMemo, useState } from "react";
import type { LlmCall } from "../../shared/api";
import { useI18n } from "../../i18n/store";
import { useAppStoreSelector } from "../../shared/store/appStore";
import { ScrollableContent } from "../../shared/virtual/ScrollableContent";
import { Pagination } from "../../shared/ui/Pagination";
import { Meter } from "../../shared/ui/ProgressRing";
import { StatusPill } from "../../shared/ui/StatusPill";
import { Icon } from "../../shared/ui/Icon";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { EmptyState } from "../../shared/ui/EmptyState";
import { CallFacts } from "./CallFacts";
import { chartPalette } from "../home/charts/chartTheme";
import { useDisplayCurrency, useExchangeRate } from "../../shared/ui/CurrencySwitch";
import { estimateCallCost } from "../home/metrics/peakOffPeakPricing";
import { callRouteLabel, callStatusLabel, callStatusTone } from "../../shared/utils/callStatus";
import { formatInteger } from "../../shared/utils/numberFormat";
import { formatDuration, formatRelativeTime } from "../../shared/utils/relativeTime";
import { chevronRightIcon, eyeIcon, activityIcon } from "../../shared/ui/icons";
import {
  callCacheHitSummary,
  callInputTokens,
  formatCallCost,
  formatCallCostExact,
  formatTokenSpeed,
  isSlowFirstToken,
  isStreamingCall,
  outputGenerationMs,
  outputTokensPerSec,
} from "./callMetrics";
import styles from "./CallTable.module.scss";

type SortKey = "created_at" | "ttfb" | "duration" | "speed" | "tokens" | "cost";

/**
 * 空列表的两种说法。
 *
 * 「一条记录都还没有」和「筛出来是空的」在界面上长得一样，但下一步动作完全不同：
 * 前者要先去发起一次对话，后者要清掉筛选条件。首屏恰好是前一种，而当时显示的是后者
 * 的说法——让第一次打开应用的人去做一件不存在的事。
 */
export function callListEmptyCopy(noCallsYet: boolean) {
  return noCallsYet
    ? {
      title: t("还没有调用记录"),
      description: t("还没有调用记录。接好模型后，这里会实时出现每一次调用。"),
    }
    : {
      title: t("没有符合条件的调用"),
      description: t("清掉筛选条件再试，或先在 Grok Build / Codex / Claude 里发起一次对话。"),
    };
}

export function CallTable({
  calls,
  noCallsYet = false,
  hidePagination = false,
  loading = false,
  onDetails,
}: {
  calls: LlmCall[];
  noCallsYet?: boolean;
  hidePagination?: boolean;
  loading?: boolean;
  onDetails: (call: LlmCall) => void;
}) {
  const { locale } = useI18n();
  const currency = useDisplayCurrency();
  const { rate: exchangeRate } = useExchangeRate();
  const pricing = useAppStoreSelector((state) => state.pricing);
  useAppStoreSelector((state) => state.theme);
  const palette = chartPalette();
  const [expanded, setExpanded] = useState<string | null>(null);
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(200);
  const [sort, setSort] = useState<{ key: SortKey; descending: boolean }>({ key: "created_at", descending: true });

  const sorted = useMemo(() => {
    const sortValue = (call: LlmCall): number | null => {
      switch (sort.key) {
        case "created_at":
          return Number.isFinite(call.created_at_ms) ? call.created_at_ms : null;
        case "ttfb":
          return typeof call.ttfb_ms === "number" && Number.isFinite(call.ttfb_ms) ? call.ttfb_ms : null;
        case "duration":
          return typeof call.duration_ms === "number" && Number.isFinite(call.duration_ms) ? call.duration_ms : null;
        case "speed":
          return outputTokensPerSec(call);
        case "tokens":
          return call.total_tokens ?? callInputTokens(call).totalInputTokens + (call.output_tokens ?? 0);
        case "cost":
          return estimateCallCost(call, pricing, currency)?.cost ?? null;
      }
    };
    return [...calls].sort((left, right) => {
      const lv = sortValue(left);
      const rv = sortValue(right);
      if (lv === null && rv === null) return 0;
      if (lv === null) return 1;
      if (rv === null) return -1;
      return (lv - rv) * (sort.descending ? -1 : 1);
    });
  }, [calls, currency, exchangeRate, pricing, sort]);
  const pageCount = Math.max(1, Math.ceil(sorted.length / pageSize));
  const currentPage = Math.min(page, pageCount);
  useEffect(() => {
    if (page > pageCount) setPage(pageCount);
  }, [page, pageCount]);
  const rows = hidePagination
    ? sorted
    : sorted.slice((currentPage - 1) * pageSize, currentPage * pageSize);

  const toggleSort = (key: SortKey) => setSort((current) => current.key === key
    ? { key, descending: !current.descending }
    : { key, descending: true });

  // 一条记录都没有，和"被筛掉了"是两回事：第一种情况下让人去清筛选条件，是把用户
  // 支到一件不存在的事上（首屏就是这个状态）。
  if (!loading && calls.length === 0) {
    const copy = callListEmptyCopy(noCallsYet);
    return <EmptyState icon={activityIcon} title={copy.title} description={copy.description} />;
  }

  return <div className={styles.root}>
    <ScrollableContent
      className={styles.viewport}
      contentClassName={styles.tableContent}
      /* 常规桌面宽度直接铺满，窄窗口由横向滚动接管，保证操作与费用列完整可达。 */
      horizontal
    >
      <div className={styles.table} role="table" aria-label={t("调用记录")}>
        <div className={styles.head} role="row">
          <span className={styles.expanderCell} aria-hidden="true" />
          <span role="columnheader">{t("状态")}</span>
          <span role="columnheader">{t("模型")}</span>
          <span role="columnheader">{t("思考强度")}</span>
          <SortHeader label={t("时间")} active={sort.key === "created_at"} descending={sort.descending} onClick={() => toggleSort("created_at")} />
          <span role="columnheader">{t("路由")}</span>
          <SortHeader label={t("首字")} active={sort.key === "ttfb"} descending={sort.descending} onClick={() => toggleSort("ttfb")} />
          <SortHeader label={t("总耗时")} active={sort.key === "duration"} descending={sort.descending} onClick={() => toggleSort("duration")} />
          <SortHeader label={t("速度")} active={sort.key === "speed"} descending={sort.descending} onClick={() => toggleSort("speed")} />
          <SortHeader label="Token" active={sort.key === "tokens"} descending={sort.descending} onClick={() => toggleSort("tokens")} />
          <SortHeader label={t("费用")} active={sort.key === "cost"} descending={sort.descending} onClick={() => toggleSort("cost")} />
          <span className={styles.actionsCell} role="columnheader">{t("操作")}</span>
        </div>
        {loading
          ? Array.from({ length: 12 }, (_, index) => (
            <div key={`sk-${index}`} className={styles.rowGroup} aria-hidden="true">
              <div className={`${styles.row} ${styles.skeletonRow}`}>
                <span className={`${styles.skeletonBlock} ${styles.skeletonDot}`} />
                <span className={`${styles.skeletonBlock} ${styles.skeletonPill}`} />
                <span className={styles.skeletonBlock} style={{ width: `${62 + (index % 3) * 14}%` }} />
                <span className={`${styles.skeletonBlock} ${styles.skeletonPillSm}`} />
                <span className={styles.skeletonBlock} style={{ width: "74%" }} />
                <span className={`${styles.skeletonBlock} ${styles.skeletonPillWide}`} />
                <span className={styles.skeletonBlock} style={{ width: "78%", justifySelf: "end" }} />
                <span className={styles.skeletonBlock} style={{ width: "72%", justifySelf: "end" }} />
                <span className={`${styles.skeletonBlock} ${styles.skeletonPill}`} style={{ justifySelf: "end" }} />
                <span className={styles.skeletonTokenCol}>
                  <span className={styles.skeletonBlock} style={{ width: `${56 + (index % 4) * 10}%`, height: 11 }} />
                  <span className={styles.skeletonBlock} style={{ width: "100%", height: 4 }} />
                </span>
                <span className={styles.skeletonBlock} style={{ width: "82%", justifySelf: "end" }} />
                <span className={`${styles.skeletonBlock} ${styles.skeletonDot}`} style={{ justifySelf: "center" }} />
              </div>
            </div>
          ))
          : rows.map((call) => {
          const inputBreakdown = callInputTokens(call);
          const total = call.total_tokens ?? (inputBreakdown.totalInputTokens + (call.output_tokens ?? 0));
          const isOpen = expanded === call.call_id;
          const speed = outputTokensPerSec(call);
          const genMs = outputGenerationMs(call);
          const cacheSummary = callCacheHitSummary(call);
          const streaming = isStreamingCall(call);
          const slowTtfb = isSlowFirstToken(call.ttfb_ms);
          const costEstimate = estimateCallCost(call, pricing, currency);
          const periodLabel = costEstimate
            ? [
              costEstimate.period === "peak"
                ? t("高峰")
                : costEstimate.period === "off_peak"
                  ? t("低谷")
                  : t("固定"),
              ...(costEstimate.tierLabels ?? []),
            ].join(" · ")
            : null;

          return <div key={call.call_id} className={styles.rowGroup}>
            <div className={styles.row} role="row" data-open={isOpen || undefined}>
              <button
                type="button"
                className={styles.expanderCell}
                aria-expanded={isOpen}
                aria-label={isOpen ? t("收起详情") : t("展开详情")}
                onClick={() => setExpanded(isOpen ? null : call.call_id)}
              >
                <Icon icon={chevronRightIcon} size="1em" className={styles.chevron} data-open={isOpen || undefined} />
              </button>
              <span role="cell"><StatusPill tone={callStatusTone(call.status)} title={call.status}>{callStatusLabel(call.status)}</StatusPill></span>
              <span className={styles.model} role="cell">
                <span className={styles.modelName} title={call.model_id || call.display_name || undefined}>
                  {call.model_id || call.display_name || "—"}
                </span>
                {call.purpose === "compaction-summary" && <span className={styles.purposeBadge}>{t("压缩摘要")}</span>}
              </span>
              {/* 未开启思考强度也是一个明确取值，直接写 none，留空会让人以为没采到。 */}
              <span className={styles.effortCell} role="cell">
                <span
                  className={styles.effortBadge}
                  data-muted={call.reasoning_effort ? undefined : true}
                  title={t("思考强度：{effort}", { effort: call.reasoning_effort ?? "none" })}
                >
                  {call.reasoning_effort ?? "none"}
                </span>
              </span>
              <span className={styles.time} role="cell" title={Number.isFinite(call.created_at_ms) ? new Date(call.created_at_ms).toLocaleString() : "-"}>
                {formatRelativeTime(call.created_at_ms, locale)}
              </span>
              <span className={styles.routeCell} role="cell">
                <span className={styles.route} data-route={call.route} title={callRouteLabel(call)}>
                  <SourceIcon sourceId={call.client_source} size="1em" className={styles.routeIcon} />
                  <span className={styles.routeText}>{callRouteLabel(call)}</span>
                </span>
              </span>
              <span
                className={`${styles.number} ${slowTtfb ? styles.slowNumber : ""}`}
                role="cell"
                title={call.ttfb_ms !== null
                  ? t("首字延迟（TTFB）：{time}", { time: formatDuration(call.ttfb_ms) })
                  : t("未采集首字延迟")}
              >
                {formatDuration(call.ttfb_ms)}
              </span>
              <span className={styles.number} role="cell">{formatDuration(call.duration_ms)}</span>
              <span className={styles.speedCell} role="cell">
                {speed !== null ? (
                  <span
                    className={styles.speedBadge}
                    title={t("输出速度：{tokens} Token ÷ {time} 生成耗时", {
                      tokens: formatInteger(call.output_tokens ?? 0),
                      time: formatDuration(genMs),
                    })}
                  >
                    <span>{formatTokenSpeed(speed)}</span>
                    <span className={styles.speedUnit}>t/s</span>
                  </span>
                ) : (
                  <span className={styles.emptyValue}>—</span>
                )}
              </span>
              <span
                className={styles.tokens}
                role="cell"
                title={total > 0
                  ? t("输入 {input} · 缓存命中 {cacheRead} · 缓存写入 {cacheWrite} · 输出 {output}", {
                    input: formatInteger(inputBreakdown.freshInputTokens),
                    cacheRead: formatInteger(inputBreakdown.cacheReadTokens),
                    cacheWrite: formatInteger(inputBreakdown.cacheWriteTokens),
                    output: formatInteger(call.output_tokens ?? 0),
                  })
                  : undefined}
              >
                <span className={styles.tokenHead}>
                  {total > 0
                    ? <span className={styles.tokenValue}>{formatInteger(total)}</span>
                    : <span className={styles.emptyValue}>—</span>}
                  {streaming && <span className={styles.streamBadge}>{t("流")}</span>}
                  {cacheSummary && (
                    <span
                      className={cacheSummary.hit ? styles.cacheHit : styles.cacheMiss}
                      title={t("提示词缓存：命中 {hit} / 总输入 {total}", {
                        hit: formatInteger(cacheSummary.readTokens),
                        total: formatInteger(cacheSummary.totalInputTokens),
                      })}
                    >
                      {cacheSummary.hit ? t("缓存 {pct}%", { pct: cacheSummary.percent }) : t("未命中")}
                    </span>
                  )}
                </span>
                {total > 0 && (
                  <span className={styles.tokenMeter}>
                    <Meter
                      height={4}
                      ariaLabel={t("{tokens} Token 的构成", { tokens: formatInteger(total) })}
                      segments={[
                        { value: inputBreakdown.freshInputTokens, color: palette.input, label: t("输入（非缓存）") },
                        { value: inputBreakdown.cacheReadTokens, color: palette.cacheRead, label: t("缓存输入") },
                        { value: inputBreakdown.cacheWriteTokens, color: palette.cacheWrite, label: t("缓存写入") },
                        { value: call.output_tokens ?? 0, color: palette.output, label: t("模型输出") },
                      ]}
                    />
                  </span>
                )}
              </span>
              <span role="cell">
                {costEstimate ? (
                  <span
                    className={costEstimate.cost > 0 ? styles.costValue : styles.emptyValue}
                    title={(costEstimate.cacheWrite ?? 0) > 0
                      ? t("估算费用：{total}（输入 {input} · 输出 {output} · 缓存读 {cacheRead} · 缓存写 {cacheWrite} · {period}）", {
                        total: formatCallCostExact(costEstimate.cost, currency),
                        input: formatCallCostExact(costEstimate.input, currency),
                        output: formatCallCostExact(costEstimate.output, currency),
                        cacheRead: formatCallCostExact(costEstimate.cacheRead, currency),
                        cacheWrite: formatCallCostExact(costEstimate.cacheWrite ?? 0, currency),
                        period: periodLabel ?? "",
                      })
                      : t("估算费用：{total}（输入 {input} · 输出 {output} · 缓存 {cacheRead} · {period}）", {
                        total: formatCallCostExact(costEstimate.cost, currency),
                        input: formatCallCostExact(costEstimate.input, currency),
                        output: formatCallCostExact(costEstimate.output, currency),
                        cacheRead: formatCallCostExact(costEstimate.cacheRead, currency),
                        period: periodLabel ?? "",
                      })}
                  >
                    {formatCallCost(costEstimate.cost, currency)}
                  </span>
                ) : total > 0 ? (
                  <span
                    className={styles.emptyValue}
                    title={t("该模型未配置当前币种单价，如需查看费用请前往「计价 → 模型定价」配置")}
                  >
                    {t("未定价")}
                  </span>
                ) : (
                  <span className={styles.emptyValue}>—</span>
                )}
              </span>
              <span className={styles.actionsCell} role="cell">
                <TooltipTrigger label={t("查看详情")}>
                  <button type="button" className={styles.rowAction} aria-label={t("查看详情")} onClick={() => onDetails(call)}>
                    <Icon icon={eyeIcon} size="1.05em" />
                  </button>
                </TooltipTrigger>
              </span>
            </div>
            {isOpen && <div className={styles.expansion}><CallFacts call={call} /></div>}
          </div>;
        })}
      </div>
    </ScrollableContent>
    {!hidePagination && !loading && (
      <Pagination
        page={currentPage}
        pageCount={pageCount}
        pageSize={pageSize}
        pageSizes={[20, 50, 100, 200]}
        total={sorted.length}
        onPageChange={setPage}
        onPageSizeChange={(next) => { setPageSize(next); setPage(1); }}
      />
    )}
  </div>;
}

function SortHeader({
  label,
  active,
  descending,
  onClick,
}: {
  label: string;
  active: boolean;
  descending: boolean;
  onClick: () => void;
}) {
  return <button
    type="button"
    role="columnheader"
    className={styles.sortable}
    aria-sort={active ? (descending ? "descending" : "ascending") : "none"}
    onClick={onClick}
  >
    {label}
    <span className={styles.sortMark} data-active={active || undefined}>{active && !descending ? "↑" : "↓"}</span>
  </button>;
}
