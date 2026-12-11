import { useEffect, useMemo, useRef, useState } from "react";
import { useLocation, useNavigate } from "react-router-dom";
import { useKeepAliveContext } from "keepalive-for-react";
import { Clock3, SlidersHorizontal } from "lucide-react";
import { api, pluginText, type Overview, type OverviewTokenUsageBucket } from "../../shared/api";
import { requestRangeOverview } from "./overview/rangeOverviewRequest";
import { ContributionCalendarChart } from "./charts/ContributionCalendarChart";
import { DailyTokenUsageChart } from "./charts/DailyTokenUsageChart";
import { UsageEmptyState } from "./charts/UsageEmptyState";
import { HomeMetrics } from "./metrics/HomeMetrics";
import { fetchHourlyUsage, hasPeakOffPeakPricing, sumHourlyCost } from "./metrics/peakOffPeakPricing";
import { currencyOf } from "./metrics/tokenCost";
import { PageContent } from "../../shell/layout/PageContent";
import type { VirtualPageSection } from "../../shell/layout/VirtualPage";
import { ModelUsageList } from "./overview/ModelUsageList";
import { bucketStart, bucketStats, callsPerBucket, modelUsage, peakDay, sumStats } from "./overview/overviewStats";
import { RecentCalls } from "./overview/RecentCalls";
import { OverviewTimeRangeFilter, type OverviewRangePreset, type QuickPreset } from "./overview/OverviewTimeRangeFilter";
import { PageActions } from "../../shell/PageActions";
import { appStore, useAppStoreSelector } from "../../shared/store/appStore";
import { formatTimeInput, parseTimeInput } from "../../shared/utils/parseTimeInput";
import { modelProviderName } from "../../shared/utils/modelProvider";
import { formatCompactInteger } from "../../shared/utils/numberFormat";
import { PageTitle } from "../../shared/ui/PageTitle";
import { Button } from "../../shared/ui/Button";
import { TitledCard } from "../../shared/ui/TitledCard";
import { claudeIcon, flatColorOrganizationIcon, openAiIcon } from "../../shared/ui/icons";
import { useI18n } from "../../i18n/store";
import styles from "./HomePage.module.scss";

import type { TimeRange } from "./overview/rangeOverviewRequest";

const CALENDAR_DAYS_HALF_YEAR = 180;
const CALENDAR_DAYS_YEAR = 365;
const DAY_MS = 24 * 60 * 60_000;
const OVERVIEW_REFRESH_INTERVAL_MS = 2_000;
/// 区间概览（整段 token 聚合 + 日粒度的小时分桶）比"最近调用"贵得多：
/// 每 2 秒重算一遍会把服务端读 IO 按 15 倍放大。实时刷新只给调用列表，
/// 区间卡片按这个间隔推进；焦点/可见性回来时强制刷新一次。
const RANGE_REFRESH_INTERVAL_MS = 30_000;

function localDateKey(ms: number) {
  const date = new Date(ms);
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, "0");
  const day = String(date.getDate()).padStart(2, "0");
  return `${year}-${month}-${day}`;
}

function contributionCalendarData(overview: Overview, endMs: number, days: number) {
  const tokensByDate = new Map<string, number>();
  for (const bucket of overview.token_usage_series) {
    const date = localDateKey(bucket.bucket_start_ms);
    const tokens = bucket.input_tokens + bucket.cache_read_tokens + bucket.cache_write_tokens + bucket.output_tokens;
    tokensByDate.set(date, (tokensByDate.get(date) ?? 0) + tokens);
  }
  const lastDay = new Date(Math.max(0, endMs - 1));
  lastDay.setHours(0, 0, 0, 0);
  const firstDayMs = lastDay.getTime() - (days - 1) * DAY_MS;
  return Array.from({ length: days }, (_, offset) => {
    const date = localDateKey(firstDayMs + offset * DAY_MS);
    return { date, tokens: tokensByDate.get(date) ?? 0 };
  });
}

function isActiveBucket(bucket: OverviewTokenUsageBucket) {
  return bucket.input_tokens + bucket.cache_read_tokens + bucket.cache_write_tokens + bucket.output_tokens > 0
    || bucket.models.length > 0;
}

function presetRange(preset: Exclude<OverviewRangePreset, "custom">, now = new Date()): TimeRange {
  if (preset === "all") return {};
  const endMs = now.getTime();
  if (preset === "today") {
    const start = new Date(now);
    start.setHours(0, 0, 0, 0);
    return { startMs: start.getTime(), endMs };
  }
  if (preset === "month") {
    const start = new Date(now);
    start.setMonth(start.getMonth() - 1);
    return { startMs: start.getTime(), endMs };
  }
  const duration = preset === "hour" ? 60 * 60_000 : 7 * 24 * 60 * 60_000;
  return { startMs: endMs - duration, endMs };
}

const ONBOARDING_DISMISSED_KEY = "byok.onboarding-dismissed";

export function HomePage() {
  const overview = useAppStoreSelector((state) => state.overview);
  const calls = useAppStoreSelector((state) => state.calls);
  const busy = useAppStoreSelector((state) => state.busy);
  const models = useAppStoreSelector((state) => state.models);
  const modelsLoaded = useAppStoreSelector((state) => state.modelsLoaded);
  const plugins = useAppStoreSelector((state) => state.plugins);
  const pricing = useAppStoreSelector((state) => state.pricing);
  const offline = useAppStoreSelector((state) => state.offline);
  const { locale } = useI18n();
  const navigate = useNavigate();
  const location = useLocation();
  const [onboardingDismissed, setOnboardingDismissed] = useState(() => {
    try { return localStorage.getItem(ONBOARDING_DISMISSED_KEY) === "1"; } catch { return false; }
  });
  const [preset, setPreset] = useState<OverviewRangePreset>("today");
  const [calendarSpan, setCalendarSpan] = useState<"halfYear" | "year">("halfYear");
  const [quick, setQuick] = useState<QuickPreset | null>(null);
  const [customRange, setCustomRange] = useState<TimeRange | null>(null);
  const [customOpen, setCustomOpen] = useState(false);
  const [customStart, setCustomStart] = useState("");
  const [customEnd, setCustomEnd] = useState("");
  const [selectedModels, setSelectedModels] = useState<string[]>([]);
  const [appliedModels, setAppliedModels] = useState<string[]>([]);
  const [rangeOverview, setRangeOverview] = useState<Overview | null>(null);
  const [loadedRange, setLoadedRange] = useState<TimeRange | null>(null);
  const [rangeError, setRangeError] = useState<string | null>(null);
  const [rangeBusy, setRangeBusy] = useState(false);
  const rangeBusyRef = useRef(false);
  const lastRangeRefreshRef = useRef(Date.now());
  const lastOverviewRefreshRef = useRef(Date.now());
  const [refreshVersion, setRefreshVersion] = useState(0);
  const [pricingSeries, setPricingSeries] = useState<OverviewTokenUsageBucket[] | null>(null);
  const [pricingSource, setPricingSource] = useState<TimeRange | null>(null);
  const [pricingFailure, setPricingFailure] = useState<"range" | "read" | null>(null);
  // 概览的默认范围不是持久化偏好：每次从其它页面切回来都重新从「今日」开始。
  // 页面被 keepalive 缓存，仅靠 useState 初值只在进程启动时生效，所以盯住 active 的上升沿。
  const { active } = useKeepAliveContext();
  const wasActive = useRef(active);
  useEffect(() => {
    if (active && !wasActive.current) {
      setPreset("today");
      setQuick(null);
      setCustomRange(null);
      setCustomOpen(false);
    }
    wasActive.current = active;
  }, [active]);
  const selectedRange = preset === "custom" ? customRange : presetRange(preset);

  useEffect(() => {
    setRangeOverview(null);
    setLoadedRange(null);
    setRangeError(null);
  }, [preset, customRange, appliedModels]);

  useEffect(() => {
    if (!selectedRange) return;
    lastRangeRefreshRef.current = Date.now();
    rangeBusyRef.current = true;
    setRangeBusy(true);
    // 区间请求的代际管理在 rangeOverviewRequest.ts：快速切换尺度/刷新时 abort 上一发，
    // 并且让旧的那一发回来后不再落地（失败时清掉区间数据并留下错误：`overview` 是全量
    // 数据，拿它兜底会把"近30天"的徽标挂到全量数字上——宁可什么都不显示，也不能显示
    // 错口径的数字）。
    return requestRangeOverview({ range: selectedRange, modelHashes: appliedModels }, {
      onLoaded: (next, range) => {
        setRangeOverview(next);
        setLoadedRange(range);
        setRangeError(null);
      },
      onFailed: (message) => {
        setRangeOverview(null);
        setRangeError(message);
      },
      onSettled: () => {
        rangeBusyRef.current = false;
        setRangeBusy(false);
      },
    });
    // overview 只在渲染里当兜底数据用，不参与这次请求；把它列进依赖会让每次
    // store 刷新都重复抓同一段范围。
  }, [preset, customRange, refreshVersion, appliedModels]);

  useEffect(() => {
    if (location.pathname !== "/") return;
    let disposed = false;
    const refreshCurrentRange = (force = false) => {
      if (disposed || document.visibilityState !== "visible") return;
      void appStore.refreshCalls();
      const now = Date.now();
      const elapsed = now - lastRangeRefreshRef.current;
      const due = force ? elapsed >= OVERVIEW_REFRESH_INTERVAL_MS : elapsed >= RANGE_REFRESH_INTERVAL_MS;
      if (due && !rangeBusyRef.current) {
        lastRangeRefreshRef.current = now;
        setRefreshVersion((version) => version + 1);
      }
    };
    const refreshOnReturn = () => {
      if (disposed || document.visibilityState !== "visible") return;
      const now = Date.now();
      // 年度热力图（全历史概览）避免每次窗口获焦就重复扫库，按 30 秒节流推进。
      if (now - lastOverviewRefreshRef.current >= RANGE_REFRESH_INTERVAL_MS) {
        lastOverviewRefreshRef.current = now;
        void appStore.refreshOverview();
      }
      refreshCurrentRange(true);
    };
    const interval = window.setInterval(() => refreshCurrentRange(), OVERVIEW_REFRESH_INTERVAL_MS);
    window.addEventListener("focus", refreshOnReturn);
    document.addEventListener("visibilitychange", refreshOnReturn);
    return () => {
      disposed = true;
      window.clearInterval(interval);
      window.removeEventListener("focus", refreshOnReturn);
      document.removeEventListener("visibilitychange", refreshOnReturn);
    };
  }, [location.pathname]);

  const hasPeakOffPeak = useMemo(() => hasPeakOffPeakPricing(pricing), [pricing]);
  const daySeriesTruncated = Boolean(
    loadedRange?.startMs != null
    && rangeOverview?.token_usage_granularity === "day"
    && rangeOverview.token_usage_series.length > 0
    && rangeOverview.token_usage_series[0].bucket_start_ms > bucketStart(loadedRange.startMs, "day"),
  );
  const needsSecondaryPricingRead = Boolean(
    loadedRange
    && rangeOverview?.token_usage_granularity === "day"
    && (hasPeakOffPeak || daySeriesTruncated),
  );

  // 未启用分时定价且日序列完整覆盖所选区间时，直接复用主概览序列计算费用，跳过耗时的二次拉取；
  // 仅在启用峰谷分时计价或自定义范围超过 60 天被截断时才按需补全明细桶。
  useEffect(() => {
    setPricingSeries(null);
    setPricingSource(null);
    setPricingFailure(null);
    if (!needsSecondaryPricingRead || !loadedRange || !rangeOverview) return;
    let pricingRange: { startMs: number; endMs: number };
    if (loadedRange.startMs != null && loadedRange.endMs != null) {
      pricingRange = { startMs: loadedRange.startMs, endMs: loadedRange.endMs };
    } else {
      const firstActive = rangeOverview.token_usage_series.find(isActiveBucket);
      if (!firstActive) {
        setPricingSeries([]);
        setPricingSource(loadedRange);
        return;
      }
      pricingRange = { startMs: firstActive.bucket_start_ms, endMs: Date.now() };
    }
    let active = true;
    const readSeries = !hasPeakOffPeak && pricingRange.endMs - pricingRange.startMs <= 1440 * DAY_MS
      ? api.overview({
        startMs: pricingRange.startMs,
        endMs: pricingRange.endMs,
        modelHashes: appliedModels,
        bucketMs: DAY_MS,
      }).then((next) => next.token_usage_series)
      : fetchHourlyUsage(pricingRange, appliedModels);
    void readSeries
      .then(series => {
        if (active) {
          setPricingSeries(series);
          setPricingSource(loadedRange);
        }
      })
      .catch((cause: unknown) => {
        // 区间超出取数上限是客户端自己的限制，不能说成"用量读取失败"。
        if (active) setPricingFailure(cause instanceof RangeError ? "range" : "read");
      });
    return () => { active = false; };
  }, [rangeOverview, loadedRange, appliedModels, needsSecondaryPricingRead, hasPeakOffPeak]);

  const filteredOverview = rangeOverview ?? overview;
  const granularity = filteredOverview.token_usage_granularity;
  const displaySeries = useMemo(() => {
    const raw = filteredOverview.token_usage_series;
    if (preset !== "all") return raw;
    const firstActiveIdx = raw.findIndex(isActiveBucket);
    if (firstActiveIdx === -1) return raw.slice(-30);
    return raw.slice(Math.max(0, firstActiveIdx - 1));
  }, [filteredOverview.token_usage_series, preset]);
  const dailyTokenUsage = useMemo(() => displaySeries.map((bucket) => ({
    bucketStartMs: bucket.bucket_start_ms,
    inputTokens: bucket.input_tokens,
    cacheReadTokens: bucket.cache_read_tokens,
    cacheWriteTokens: bucket.cache_write_tokens,
    outputTokens: bucket.output_tokens,
  })), [displaySeries]);
  // The calendar is labelled as the past year, so it reads the unfiltered overview.
  // Feeding it the range-filtered series left eleven of the twelve months empty
  // whenever a short range was selected, which is the default.
  const todayKey = localDateKey(Date.now());
  const calendarDays = calendarSpan === "year" ? CALENDAR_DAYS_YEAR : CALENDAR_DAYS_HALF_YEAR;
  const contribution = useMemo(
    () => contributionCalendarData(overview, Date.now(), calendarDays),
    [overview, todayKey, calendarDays],
  );
  const metrics = {
    llmCalls: filteredOverview.metrics.llm_calls,
    successfulCalls: filteredOverview.metrics.successful_calls,
    failedCalls: filteredOverview.metrics.failed_calls,
    tokenUsage: filteredOverview.metrics.token_usage,
    promptTokens: filteredOverview.metrics.prompt_tokens,
    cacheReadTokens: filteredOverview.metrics.cache_read_tokens,
    cacheWriteTokens: filteredOverview.metrics.cache_write_tokens,
  };
  const currency = currencyOf(locale);
  const pricingInput = !rangeOverview
    ? null
    : needsSecondaryPricingRead
      ? (pricingSource === loadedRange ? pricingSeries : null)
      : rangeOverview.token_usage_series;
  const estimate = useMemo(
    () => (pricingInput === null
      ? null
      : sumHourlyCost(pricingInput, pricing, currency, {
        bucketMs: granularity === "minute" ? 60_000 : 3_600_000,
      })),
    [pricingInput, pricing, currency, granularity],
  );
  const costs = useMemo(() => {
    const result = new Map<number, number>();
    for (const hour of estimate?.hours ?? []) {
      const start = bucketStart(hour.bucket_start_ms, granularity);
      result.set(start, (result.get(start) ?? 0) + hour.cost);
    }
    return result;
  }, [estimate, granularity]);
  const stats = useMemo(() => bucketStats(displaySeries, costs), [displaySeries, costs]);
  const callCounts = useMemo(() => callsPerBucket(displaySeries), [displaySeries]);
  const modelRows = useMemo(() => estimate ? estimate.models.map(row => ({ ...row, share: estimate.totalTokens > 0 ? row.tokens / estimate.totalTokens : 0 })) : modelUsage(filteredOverview.token_usage_series), [estimate, filteredOverview.token_usage_series]);
  const totals = useMemo(() => sumStats(stats), [stats]);
  const busiest = useMemo(() => peakDay(stats), [stats]);
  const rangeIsEmpty = stats.length > 0 && stats.every((stat) => stat.totalTokens === 0);

  const openCustom = (open: boolean) => {
    if (open && !customStart && !customEnd) {
      const now = new Date();
      setCustomEnd(formatTimeInput(now));
      setCustomStart(formatTimeInput(new Date(now.getTime() - 60 * 60_000)));
    }
    setCustomOpen(open);
  };
  const applyCustom = () => {
    const startMs = parseTimeInput(customStart);
    const endMs = parseTimeInput(customEnd);
    if (startMs === null || endMs === null || startMs >= endMs) return;
    setCustomRange({ startMs, endMs });
    setAppliedModels(selectedModels);
    setQuick(null);
    setPreset("custom");
    setCustomOpen(false);
  };
  const selectQuick = (durationMs: number) => {
    const end = new Date();
    const start = new Date(end.getTime() - durationMs);
    setCustomStart(formatTimeInput(start));
    setCustomEnd(formatTimeInput(end));
    setCustomRange({ startMs: start.getTime(), endMs: end.getTime() });
    setAppliedModels(selectedModels);
    setQuick(durationMs === 4 * 60 * 60_000 ? "four-hours" : "twenty-four-hours");
    setPreset("custom");
    setCustomOpen(false);
  };
  const selectPreset = (value: Exclude<OverviewRangePreset, "custom">) => {
    setAppliedModels(selectedModels);
    setPreset(value);
    setQuick(null);
    setCustomOpen(false);
  };
  /** 图表和日历都支持把范围收到一个时间点上，这样「哪一天用的多」可以直接追问。 */
  const zoomToRange = (startMs: number, endMs: number) => {
    setCustomStart(formatTimeInput(new Date(startMs)));
    setCustomEnd(formatTimeInput(new Date(endMs)));
    setCustomRange({ startMs, endMs });
    setAppliedModels(selectedModels);
    setQuick(null);
    setPreset("custom");
  };
  const refresh = async () => {
    lastOverviewRefreshRef.current = Date.now();
    lastRangeRefreshRef.current = Date.now();
    await appStore.refresh();
    setRefreshVersion((version) => version + 1);
  };
  const modelOptions = useMemo(() => [
    ...models.map((model) => ({
      value: model.model_hash,
      label: model.display_name,
      group: modelProviderName(model),
      icon: model.type === "anthropic" ? claudeIcon : openAiIcon,
    })),
    ...plugins.flatMap((plugin) => plugin.providers.flatMap((provider) =>
      provider.configured ? provider.models.filter((model) => model.enabled).map((model) => ({
        value: model.id,
        label: model.displayName,
        group: pluginText(provider.displayName, locale) || model.pluginName,
        iconSrc: model.icon || undefined,
        icon: model.icon ? undefined : flatColorOrganizationIcon,
      })) : [],
    )),
  ], [locale, models, plugins]);

  const clearModelFilter = () => {
    setSelectedModels([]);
    setAppliedModels([]);
  };

  const rangeLabel = presetLabel(preset, quick, customRange, locale);
  const selectedModelLabels = useMemo(() => {
    if (appliedModels.length === 0) return [];
    const labelByValue = new Map(modelOptions.map((option) => [option.value, option.label]));
    return appliedModels.map((value) => labelByValue.get(value) ?? value);
  }, [appliedModels, modelOptions]);
  const modelFilterSummary = selectedModelLabels.length === 0
    ? null
    : selectedModelLabels.length === 1
      ? selectedModelLabels[0]
      : t("{count} 个模型", { count: selectedModelLabels.length });
  const scopeLabel = modelFilterSummary ? `${rangeLabel} · ${modelFilterSummary}` : rangeLabel;
  const modelEmptyScopeLabel = preset === "all" && !modelFilterSummary ? undefined : scopeLabel;

  const usageDescription = stats.length === 0
    ? t("还没有 {scope} 的用量数据。", { scope: scopeLabel })
    : rangeIsEmpty
      ? (modelFilterSummary
        ? t("{range}内所选模型（{model}）没有调用记录。", { range: rangeLabel, model: modelFilterSummary })
        : preset === "all"
          ? t("当前还没有任何调用记录。")
          : t("{range}没有调用记录。", { range: rangeLabel }))
      : granularity === "day"
        ? t("合计 {tokens} Token · 日均 {average} · 峰值 {peak}（{peakTokens}）", {
          tokens: formatCompactInteger(totals.totalTokens),
          average: formatCompactInteger(Math.round(totals.totalTokens / stats.length)),
          peak: busiest ? formatBucketLabel(busiest.startMs, granularity, locale) : "-",
          peakTokens: formatCompactInteger(busiest?.totalTokens ?? 0),
        })
        : t("合计 {tokens} Token · 均值 {average} · 峰值 {peak}（{peakTokens}）", {
          tokens: formatCompactInteger(totals.totalTokens),
          average: formatCompactInteger(Math.round(totals.totalTokens / stats.length)),
          peak: busiest ? formatBucketLabel(busiest.startMs, granularity, locale) : "-",
          peakTokens: formatCompactInteger(busiest?.totalTokens ?? 0),
        });

  const filterBadges = (
    <div className={styles.filterBadgeGroup}>
      <span className={styles.rangeBadge}>
        <Clock3 size={11} strokeWidth={2} aria-hidden="true" />
        <span>{rangeLabel}</span>
      </span>
      {modelFilterSummary && (
        <span className={styles.filterBadge} title={selectedModelLabels.join("、")}>
          <SlidersHorizontal size={11} strokeWidth={2} aria-hidden="true" />
          <span>{modelFilterSummary}</span>
        </span>
      )}
    </div>
  );

  // 范围查询失败时，区间口径的数字一个都不渲染（指标、Token 图表、模型用量）：
  // 以前失败会静默回退到全量数据，徽标写着"近30天"、数字却是全量，用户以为看的是区间。
  const rangeSections: VirtualPageSection[] = rangeError ? [
    {
      key: "range-error",
      estimatedHeight: 170,
      content: <TitledCard
        title={t("时间范围数据")}
        description={t("所选范围的统计没有取到；这里不显示全量数据，避免与区间口径混淆。")}
        action={filterBadges}
      >
        <div className={styles.errorBlock}>
          <div>
            <strong>{t("这个范围的数据加载失败")}</strong>
            <small>{rangeError}</small>
          </div>
          <Button size="small" disabled={rangeBusy} onClick={() => setRefreshVersion((version) => version + 1)}>
            {rangeBusy ? t("重试中…") : t("重试")}
          </Button>
        </div>
      </TitledCard>,
    },
  ] : [
    {
      key: "metrics",
      estimatedHeight: 132,
      content: <HomeMetrics
        data={metrics}
        stats={stats}
        callCounts={callCounts}
        estimate={estimate}
        pricingFailure={granularity === "day" ? pricingFailure : null}
        refreshVersion={refreshVersion}
        onOpenPricing={() => void navigate("/settings?section=usage")}
      />,
    },
    {
      key: "usage",
      estimatedHeight: 360,
      content: <TitledCard
        title={t("Token 用量")}
        description={usageDescription}
        action={filterBadges}
      >
        {rangeIsEmpty
          ? <UsageEmptyState
            offline={offline}
            modelsLoaded={modelsLoaded}
            hasModels={modelOptions.length > 0}
            preset={preset}
            quick={quick}
            rangeLabel={rangeLabel}
            modelFilterSummary={modelFilterSummary}
            onSelectPreset={selectPreset}
            onClearModels={clearModelFilter}
            onRefresh={() => void refresh()}
            onNavigateModels={() => void navigate("/models")}
            onNavigateTutorial={() => void navigate("/tutorial")}
          />
          : <div className={styles.chartBlock}>
            <DailyTokenUsageChart
              data={dailyTokenUsage}
              granularity={granularity}
              onSelectBucket={(bucketStartMs) => zoomToRange(bucketStartMs, bucketStartMs + bucketSpan(bucketStartMs, granularity))}
            />
          </div>}
      </TitledCard>,
    },
  ];
  const showOnboarding = modelsLoaded && models.length === 0 && !offline && !onboardingDismissed;
  const sections: VirtualPageSection[] = [
    ...(showOnboarding ? [{
      key: "onboarding",
      estimatedHeight: 165,
      content: <section className={styles.onboardingBanner} aria-label={t("快速开始")}>
        <div className={styles.onboardingHeader}>
          <div>
            <strong>{t("3 步完成首次配置")}</strong>
            <small>{t("配置好模型与客户端接管后，这里会实时展示调用统计与费用估算。")}</small>
          </div>
          <Button size="small" onClick={() => {
            setOnboardingDismissed(true);
            try { localStorage.setItem(ONBOARDING_DISMISSED_KEY, "1"); } catch {}
          }}>{t("不再提示")}</Button>
        </div>
        <ol className={styles.onboardingSteps}>
          <li>
            <strong>{t("1. 添加模型")}</strong>
            <span>{t("填写接口地址与 API Key，并测试连通性。")}</span>
          </li>
          <li>
            <strong>{t("2. 接管客户端")}</strong>
            <span>{t("在 Grok Build、Codex 或 Claude 中选择本机网关。")}</span>
          </li>
          <li>
            <strong>{t("3. 发起对话")}</strong>
            <span>{t("回到首页查看 Token 消耗、缓存命中与调用详情。")}</span>
          </li>
        </ol>
        <div className={styles.onboardingActions}>
          <Button size="small" variant="primary" onClick={() => void navigate("/models")}>{t("前往模型库")}</Button>
          <Button size="small" onClick={() => void navigate("/tutorial")}>{t("查看使用教程")}</Button>
        </div>
      </section>,
    }] : []),
    ...rangeSections,
    {
      key: "calendar",
      estimatedHeight: 168,
      content: <TitledCard
        title={t("每日用量")}
        description={calendarSpan === "year" ? t("过去一年，每格一天；颜色越亮用量越高。") : t("过去六个月，每格一天；颜色越亮用量越高。")}
        action={
          <div className={styles.calendarSwitch} role="group" aria-label={t("每日用量时间范围")}>
            <button
              type="button"
              className={styles.calendarSwitchItem}
              aria-pressed={calendarSpan === "halfYear"}
              onClick={() => setCalendarSpan("halfYear")}
            >
              {t("近 6 个月")}
            </button>
            <button
              type="button"
              className={styles.calendarSwitchItem}
              aria-pressed={calendarSpan === "year"}
              onClick={() => setCalendarSpan("year")}
            >
              {t("近 1 年")}
            </button>
          </div>
        }
      >
        <div className={styles.calendarBlock}>
          <ContributionCalendarChart
            data={contribution}
            onSelectDay={(date) => {
              const startMs = Date.parse(`${date}T00:00:00`);
              zoomToRange(startMs, startMs + DAY_MS);
            }}
          />
        </div>
      </TitledCard>,
    },
    {
      key: "insight",
      estimatedHeight: 240,
      content: <div className={styles.twoColumn}>
        <TitledCard
          title={t("最近调用")}
          description={t("按时间倒序，点击一行查看完整请求。")}
          action={<button type="button" className={styles.linkButton} onClick={() => void navigate("/calls")}>{t("全部记录")}</button>}
        >
          <RecentCalls calls={calls} onOpen={(call) => void appStore.openCallDetails(call.call_id)} />
        </TitledCard>
        <TitledCard
          title={t("模型用量")}
          description={modelEmptyScopeLabel ? t("按 {scope} 统计，每个模型承担了多少。", { scope: modelEmptyScopeLabel }) : t("这段时间里，每个模型承担了多少。")}
        >
          {rangeError
            ? <div className={styles.emptyBlock}><small>{t("范围数据加载失败，暂时无法按模型统计。")}</small></div>
            : <ModelUsageList
                rows={modelRows}
                currency={currency}
                emptyScopeLabel={modelEmptyScopeLabel}
                onOpenPricing={() => void navigate("/settings?section=usage")}
              />}
        </TitledCard>
      </div>,
    },
  ];

  return <>
    <PageActions><OverviewTimeRangeFilter
      value={preset}
      quick={quick}
      customOpen={customOpen}
      customStart={customStart}
      customEnd={customEnd}
      modelOptions={modelOptions}
      selectedModels={selectedModels}
      busy={busy || rangeBusy}
      onSelect={selectPreset}
      onQuickSelect={selectQuick}
      onCustomOpenChange={openCustom}
      onCustomStartChange={setCustomStart}
      onCustomEndChange={setCustomEnd}
      onSelectedModelsChange={setSelectedModels}
      onCustomApply={applyCustom}
      onRefresh={() => void refresh()}
    /></PageActions>
    <PageContent
      title={<PageTitle title={t("概览")} meta={t("用量、费用与调用，按 {range} 汇总", { range: rangeLabel })} />}
      sections={sections}
    />
  </>;
}

function bucketSpan(bucketStartMs: number, granularity: "minute" | "hour" | "day") {
  if (granularity === "minute") return 60_000;
  if (granularity === "hour") return 3_600_000;
  // 日分桶按 UTC 对齐，用下一天的起点相减可避开夏令时。
  const next = new Date(bucketStartMs);
  next.setUTCDate(next.getUTCDate() + 1);
  return next.getTime() - bucketStartMs;
}

function formatBucketLabel(bucketStartMs: number, granularity: "minute" | "hour" | "day", locale: string) {
  const date = new Date(bucketStartMs);
  if (granularity === "day") return new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", timeZone: "UTC" }).format(date);
  return new Intl.DateTimeFormat(locale, { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" }).format(date);
}

function presetLabel(preset: OverviewRangePreset, quick: QuickPreset | null, customRange: TimeRange | null, locale: string) {
  if (preset === "custom" && customRange?.startMs != null && customRange?.endMs != null) {
    const formatter = new Intl.DateTimeFormat(locale, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" });
    return `${formatter.format(new Date(customRange.startMs))} – ${formatter.format(new Date(customRange.endMs))}`;
  }
  if (quick === "four-hours") return t("近4小时");
  if (quick === "twenty-four-hours") return t("近24小时");
  switch (preset) {
    case "hour": return t("近1小时");
    case "today": return t("近1自然日");
    case "week": return t("近一周");
    case "month": return t("近一个月");
    case "all": return t("全部");
    default: return t("自定义");
  }
}
