import { useEffect, useMemo, useRef, useState } from "react";
import { useLocation } from "react-router-dom";
import { api, type ExternalUsageStatus, type LlmCall, type TokenPricingSettings } from "../../shared/api";
import { CurrencySwitch, useDisplayCurrency, useExchangeRate } from "../../shared/ui/CurrencySwitch";
import { CallTable } from "./CallTable";
import { PageContent } from "../../shell/layout/PageContent";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { PageTitle } from "../../shared/ui/PageTitle";
import { Pagination } from "../../shared/ui/Pagination";
import { Button } from "../../shared/ui/Button";
import { SearchInput } from "../../shared/ui/SearchInput";
import { Segmented } from "../../shared/ui/Segmented";
import { Select } from "../../shared/ui/Select";
import { ServiceOfflineState } from "../../shared/ui/ServiceOfflineState";
import { Card } from "../../shared/ui/Card";
import { estimateCallCost } from "../home/metrics/peakOffPeakPricing";
import type { Currency } from "../home/metrics/tokenCost";
import { callClientLabel, callClientSources, isOfficialRoute } from "../../shared/utils/callStatus";
import { formatCompactInteger } from "../../shared/utils/numberFormat";
import {
  DEFAULT_FOREGROUND_SYNC_SECONDS,
  EXTERNAL_USAGE_CHECKED_EVENT,
  EXTERNAL_USAGE_UPDATED_EVENT,
  useExternalUsageAutoSync,
} from "../../shared/utils/externalUsageSync";
import { useUsageLogRecorded } from "../../shared/utils/usageEvents";
import { formatDuration } from "../../shared/utils/relativeTime";
import { callInputTokens, callsCacheHitSummary, formatCallCost, formatCallCostExact, formatTokenSpeed, outputTokensPerSec } from "./callMetrics";
import toolbar from "../../shared/ui/Toolbar.module.scss";
import styles from "./CallsPage.module.scss";

const CALL_REFRESH_INTERVAL_MS = 2_000;
const EXT_STATUS_POLL_INTERVAL_MS = 10_000;

type StatusFilter = "all" | "completed" | "failed";
type RouteFilter = "all" | "byok" | "official" | "session_log";

export function CallsPage() {
  const currency = useDisplayCurrency();
  const { rate: exchangeRate } = useExchangeRate();
  const { calls, offline, overview, pricing } = useAppStore();
  const location = useLocation();
  const [search, setSearch] = useState("");
  const [status, setStatus] = useState<StatusFilter>("all");
  const [route, setRoute] = useState<RouteFilter>("all");
  const [model, setModel] = useState("all");
  const [client, setClient] = useState("all");
  const [extStatus, setExtStatus] = useState<ExternalUsageStatus | null>(null);
  const [observedModels, setObservedModels] = useState<string[]>([]);
  const [extRefreshSeq, setExtRefreshSeq] = useState(0);
  const [serverPage, setServerPage] = useState(1);
  const [serverPageSize, setServerPageSize] = useState(200);
  const [serverItems, setServerItems] = useState<LlmCall[] | null>(null);
  const [serverTotal, setServerTotal] = useState(0);
  const [serverError, setServerError] = useState<string | null>(null);
  const extFingerprintRef = useRef<string | null>(null);
  const serverItemsRef = useRef<LlmCall[] | null>(null);
  const lastProbedHeadRef = useRef<string | null>(null);
  const loadExtRef = useRef<((forceRefresh: boolean) => void) | null>(null);
  const lastSseRefreshRef = useRef(0);
  serverItemsRef.current = serverItems;

  useEffect(() => {
    let active = true;
    const loadObserved = () => {
      void api.observedExternalModels()
        .then(rows => {
          if (active) setObservedModels(rows.map(r => r.model_id).filter(Boolean));
        })
        .catch(() => {});
    };
    const loadExt = (forceRefresh: boolean) => {
      void api.externalUsageStatus()
        .then(next => {
          if (!active) return;
          const fingerprint = [
            next.settings.enabled ? 1 : 0,
            next.settings.merge_into_overview ? 1 : 0,
            next.storage.rows,
            next.storage.shadowed_rows,
            next.settings.enabled_sources.join(","),
          ].join("|");
          const prevFingerprint = extFingerprintRef.current;
          extFingerprintRef.current = fingerprint;
          setExtStatus(next);
          const changed = prevFingerprint !== null && prevFingerprint !== fingerprint;
          // 仅在首屏、状态指纹真正变化或显式收到外部同步更新事件时才重拉，避免双发 observedExternalModels。
          if (forceRefresh || changed) {
            setExtRefreshSeq(seq => seq + 1);
            loadObserved();
          } else if (prevFingerprint === null) {
            loadObserved();
          }
        })
        .catch(() => {});
    };
    const handleExternalUpdate = () => loadExt(true);
    // 后台定时同步写入新行后，前台再扫常返回 inserted=0（触发 CHECKED 而非 UPDATED）；
    // 这里仍核对一次 storage.rows 指纹，确保页面不会死锁停在旧条数。
    const handleExternalChecked = () => loadExt(false);
    loadExtRef.current = loadExt;
    loadExt(false);
    window.addEventListener(EXTERNAL_USAGE_UPDATED_EVENT, handleExternalUpdate);
    window.addEventListener(EXTERNAL_USAGE_CHECKED_EVENT, handleExternalChecked);
    return () => {
      active = false;
      loadExtRef.current = null;
      window.removeEventListener(EXTERNAL_USAGE_UPDATED_EVENT, handleExternalUpdate);
      window.removeEventListener(EXTERNAL_USAGE_CHECKED_EVENT, handleExternalChecked);
    };
  }, []);

  useEffect(() => {
    // 浏览器窗口失焦但仍可见时，前台扫描会暂停；轻量轮询状态指纹以便后台兜底扫描完立刻刷新列表。
    if (location.pathname !== "/calls") return;
    let active = true;
    const pollStatus = () => {
      if (!active || document.visibilityState !== "visible") return;
      void api.externalUsageStatus()
        .then(next => {
          if (!active) return;
          const fingerprint = [
            next.settings.enabled ? 1 : 0,
            next.settings.merge_into_overview ? 1 : 0,
            next.storage.rows,
            next.storage.shadowed_rows,
            next.settings.enabled_sources.join(","),
          ].join("|");
          if (extFingerprintRef.current !== null && extFingerprintRef.current !== fingerprint) {
            extFingerprintRef.current = fingerprint;
            setExtStatus(next);
            setExtRefreshSeq(seq => seq + 1);
          }
        })
        .catch(() => {});
    };
    const timer = window.setInterval(pollStatus, EXT_STATUS_POLL_INTERVAL_MS);
    return () => {
      active = false;
      window.clearInterval(timer);
    };
  }, [location.pathname]);

  useExternalUsageAutoSync({
    active: location.pathname === "/calls",
    enabled: Boolean(extStatus?.settings.enabled),
    intervalSeconds: extStatus?.settings.foreground_sync_interval_seconds ?? DEFAULT_FOREGROUND_SYNC_SECONDS,
  });

  const extLoaded = extStatus !== null;
  const externalEnabled = Boolean(
    extStatus?.settings.enabled && extStatus.settings.merge_into_overview,
  );
  useEffect(() => {
    if (extLoaded && !externalEnabled) {
      if (route === "session_log") {
        setRoute("all");
        setServerPage(1);
      }
      if (client !== "all" && !(callClientSources as readonly string[]).includes(client)) {
        setClient("all");
        setServerPage(1);
      }
    }
  }, [extLoaded, externalEnabled, route, client]);
  // 服务端 `/calls/page` 本身会读取是否合并外部日志；首屏无需等 `externalUsageStatus()` 返回即可并行拉取。
  const skipServerPage = extLoaded && !externalEnabled;
  const useServerMode = externalEnabled || (!extLoaded && serverItems !== null);

  useUsageLogRecorded(location.pathname === "/calls", () => {
    if (document.visibilityState !== "visible") return;
    const now = Date.now();
    if (now - lastSseRefreshRef.current < 1_000) return;
    lastSseRefreshRef.current = now;
    if (useServerMode) {
      if (serverPage === 1 && !search.trim()) {
        loadExtRef.current?.(true);
      } else {
        loadExtRef.current?.(false);
      }
      return;
    }
    void appStore.refreshCalls();
  });

  const headCallId = calls[0]?.call_id ?? "";
  const liveHeadKey = useMemo(() => {
    if (!useServerMode || serverPage !== 1 || search.trim() || !headCallId) return "";
    if (serverItemsRef.current?.some(item => item.call_id === headCallId)) return "";
    return headCallId;
  }, [useServerMode, headCallId, search, serverPage]);

  const modelOptions = useMemo(() => {
    const seen = new Map<string, string>();
    for (const call of calls) {
      const key = call.model_hash ?? call.model_id;
      if (!seen.has(key)) seen.set(key, call.display_name || call.model_id);
    }
    if (externalEnabled) {
      for (const name of observedModels) {
        if (!seen.has(name)) seen.set(name, name);
      }
    }
    return [...seen.entries()].map(([value, label]) => ({ value, label }));
  }, [calls, externalEnabled, observedModels]);
  const effectiveModel = model === "all" || modelOptions.some((option) => option.value === model) ? model : "all";

  useEffect(() => {
    if (skipServerPage) {
      setServerItems(null);
      setServerTotal(0);
      setServerError(null);
      return;
    }
    if (location.pathname !== "/calls") return;
    const ctrl = new AbortController();
    const timer = window.setTimeout(() => {
      void api.callsPage({
        page: serverPage,
        pageSize: serverPageSize,
        source: client,
        route,
        model: effectiveModel,
        status,
        q: search,
      }, ctrl.signal)
        .then(page => {
          setServerItems(page.items);
          setServerTotal(page.total);
          setServerError(null);
        })
        .catch((cause: unknown) => {
          if (ctrl.signal.aborted) return;
          setServerError(cause instanceof Error ? cause.message : String(cause));
          setServerItems(prev => prev ?? []);
        });
    }, search.trim() ? 220 : 0);
    return () => {
      window.clearTimeout(timer);
      ctrl.abort();
    };
  }, [skipServerPage, location.pathname, serverPage, serverPageSize, client, route, effectiveModel, status, search, extRefreshSeq, liveHeadKey]);

  useEffect(() => {
    // keepalive-for-react-router 会让本页在离开后继续挂载；仅在调用页且可见时轮询。
    // 外部合并模式下只轻查最新 1 条 call_id（< 1KB），避免每 2 秒空拉 200 条完整记录（~128KB）。
    if (location.pathname !== "/calls") return;
    let disposed = false;
    let probeCtrl: AbortController | null = null;
    const refreshCalls = () => {
      if (disposed || document.visibilityState !== "visible") return;
      if (useServerMode) {
        if (serverPage !== 1 || search.trim()) return;
        probeCtrl?.abort();
        probeCtrl = new AbortController();
        void api.latestCallId(probeCtrl.signal)
          .then(nextHead => {
            if (disposed || !nextHead) return;
            const prevHead = lastProbedHeadRef.current;
            if (nextHead === prevHead) return;
            lastProbedHeadRef.current = nextHead;
            // 首次建立基线时仅记录最新 call_id，避免首屏刚拉完 callsPage 又多余重查一次。
            if (prevHead !== null && !serverItemsRef.current?.some(item => item.call_id === nextHead)) {
              setExtRefreshSeq(seq => seq + 1);
            }
          })
          .catch(() => {});
        return;
      }
      void appStore.refreshCalls();
    };

    refreshCalls();
    const interval = window.setInterval(refreshCalls, CALL_REFRESH_INTERVAL_MS);
    window.addEventListener("focus", refreshCalls);
    document.addEventListener("visibilitychange", refreshCalls);
    return () => {
      disposed = true;
      probeCtrl?.abort();
      window.clearInterval(interval);
      window.removeEventListener("focus", refreshCalls);
      document.removeEventListener("visibilitychange", refreshCalls);
    };
  }, [location.pathname, useServerMode, serverPage, search]);

  const filtered = useMemo(() => {
    const query = search.trim().toLowerCase();
    return calls.filter((call) => {
      if (client !== "all" && call.client_source !== client) return false;
      if (status === "completed" && call.status !== "completed") return false;
      if (status === "failed" && call.status !== "failed" && call.status !== "error") return false;
      if (route === "byok" && call.route !== "local_byok") return false;
      if (route === "official" && !isOfficialRoute(call.route)) return false;
      if (effectiveModel !== "all" && (call.model_hash ?? call.model_id) !== effectiveModel) return false;
      if (!query) return true;
      // 字段缺失时按空串比对：服务端少给一个字段不该让整张表抛错。
      return [call.display_name, call.model_id, call.call_id, call.conversation_id, call.status]
        .some((field) => String(field ?? "").toLowerCase().includes(query));
    });
  }, [calls, client, effectiveModel, route, search, status]);

  const activeSourceOptions = useMemo(() => {
    const ids = new Set<string>(callClientSources);
    for (const src of extStatus?.sources ?? []) {
      if (src.calls > 0 || (src.enabled && src.implemented)) ids.add(src.id);
    }
    return [...ids].map((source) => ({ value: source, label: callClientLabel(source) }));
  }, [extStatus]);

  useEffect(() => {
    if (!useServerMode || serverItems === null) return;
    const maxPage = Math.max(1, Math.ceil(serverTotal / serverPageSize));
    if (serverPage > maxPage) {
      setServerPage(maxPage);
    }
  }, [useServerMode, serverItems, serverTotal, serverPageSize, serverPage]);

  // 首屏并行等待服务端分页返回时展示骨架屏，不再闪出本地 200 条 BYOK 记录，也不因状态接口慢而串行卡死。
  const awaitingInitialServer = !offline && !skipServerPage && serverItems === null && !serverError;
  const effectiveCalls = awaitingInitialServer ? [] : (useServerMode && serverItems !== null ? serverItems : filtered);
  const effectiveSummary = useMemo(() => summarize(effectiveCalls, pricing, currency), [currency, exchangeRate, effectiveCalls, pricing]);
  const loaded = useServerMode ? serverTotal : calls.length;
  const totalCalls = useServerMode ? serverTotal : Math.max(overview.metrics.llm_calls, loaded);
  const truncated = !useServerMode && totalCalls > loaded;
  const summary = effectiveSummary;

  const content = <div className={styles.page}>
    <Card className={styles.summary}>
      <div className={toolbar.facts}>
        <Fact loading={awaitingInitialServer} label={t("调用")} value={formatCompactInteger(summary.calls)} />
        <Fact loading={awaitingInitialServer} label={t("成功率")} value={summary.successRate === null ? "-" : `${(summary.successRate * 100).toFixed(1)}%`} tone={summary.successRate === null ? "none" : summary.successRate >= 0.95 ? "ok" : "warn"} />
        <Fact loading={awaitingInitialServer} label={t("平均首字")} value={formatDuration(summary.averageTtfb)} />
        <Fact loading={awaitingInitialServer} label={t("平均耗时")} value={formatDuration(summary.averageDuration)} />
        <Fact loading={awaitingInitialServer} label={t("平均速度")} value={summary.averageSpeed === null ? "-" : `${formatTokenSpeed(summary.averageSpeed)} t/s`} />
        <Fact loading={awaitingInitialServer} label="Token" value={formatCompactInteger(summary.tokens)} />
        <Fact
          loading={awaitingInitialServer}
          label={t("缓存命中率")}
          value={summary.cacheRate === null ? "-" : `${(summary.cacheRate * 100).toFixed(1)}%`}
          title={summary.cacheRate === null ? undefined : t("提示词缓存：命中 {hit} / 总输入 {total}", {
            hit: formatCompactInteger(summary.cacheReadTokens),
            total: formatCompactInteger(summary.cacheInputTokens),
          })}
          tone={summary.cacheRate === null ? "none" : summary.cacheRate >= 0.5 ? "ok" : summary.cacheRate > 0 ? "warn" : "bad"}
        />
        <Fact
          loading={awaitingInitialServer}
          label={t("估算费用")}
          value={summary.calls === 0 ? "-" : summary.totalCost === null ? t("未定价") : formatCallCost(summary.totalCost, currency)}
          title={summary.calls === 0
            ? undefined
            : summary.totalCost === null
              ? t("当前列表中的模型均未配置当前币种单价，如需统计费用请前往设置定价")
              : summary.unpricedCalls > 0
                ? t("{total}（另有 {count} 条未定价调用未计入）", {
                  total: formatCallCostExact(summary.totalCost, currency),
                  count: summary.unpricedCalls,
                })
                : formatCallCostExact(summary.totalCost, currency)}
          tone={summary.totalCost !== null && summary.totalCost > 0 ? "ok" : "none"}
        />
      </div>
      {!awaitingInitialServer && (useServerMode && serverTotal > effectiveCalls.length ? (
        <small className={styles.summaryNote}>
          {t("统计当前页 {shown} 条（共 {total} 条）；翻页或筛选后自动更新。", { shown: effectiveCalls.length, total: serverTotal })}
        </small>
      ) : truncated && (
        <small className={styles.summaryNote}>
          {t("只统计已加载的最新 {loaded} 条，一共 {total} 条；更早的记录不计入。", { loaded, total: totalCalls })}
        </small>
      ))}
    </Card>
    <div className={styles.toolbar}>
      <SearchInput
        className={styles.search}
        value={search}
        onValueChange={v => { setSearch(v); setServerPage(1); }}
        ariaLabel={t("搜索调用")}
        placeholder={t("搜模型、会话 ID…")}
      />
      <div className={styles.clientFilter}>
        <Select ariaLabel={t("客户端来源")} value={client} onChange={v => { setClient(v); setServerPage(1); }} options={[
          { value: "all", label: t("全部客户端") },
          ...activeSourceOptions,
        ]} />
      </div>
      <Segmented
        ariaLabel={t("按状态筛选")}
        value={status}
        options={[
          { value: "all", label: t("全部状态") },
          { value: "completed", label: t("成功") },
          { value: "failed", label: t("失败") },
        ]}
        onChange={v => { setStatus(v); setServerPage(1); }}
      />
      <Segmented
        ariaLabel={t("按路由筛选")}
        value={route}
        options={[
          { value: "all", label: t("全部路由") },
          { value: "byok", label: "BYOK" },
          { value: "official", label: t("官方") },
          ...(externalEnabled ? [{ value: "session_log" as const, label: t("会话日志") }] : []),
        ]}
        onChange={v => { setRoute(v); setServerPage(1); }}
      />
      <CurrencySwitch compact />
      {modelOptions.length > 1 && <div className={styles.modelFilter}><Select
        ariaLabel={t("按模型筛选")}
        value={effectiveModel}
        options={[{ value: "all", label: t("全部模型") }, ...modelOptions]}
        onChange={v => { setModel(v); setServerPage(1); }}
      /></div>}
      <span className={toolbar.spacer} />
      <span className={toolbar.count}>
        {awaitingInitialServer
          ? ""
          : useServerMode
            ? t("共 {count} 条", { count: serverTotal })
            : filtered.length !== calls.length
              ? t("筛出 {count} / {total} 条", { count: filtered.length, total: loaded })
              : truncated
                ? t("已加载 {count} 条", { count: loaded })
                : t("共 {count} 条", { count: loaded })}
      </span>
    </div>
    <div className={styles.tableRegion}>
      {offline && effectiveCalls.length === 0
        ? <div className={styles.offline}><ServiceOfflineState /></div>
        : serverError && effectiveCalls.length === 0
          ? <div className={styles.offline} role="alert">
              <p>{t("读取失败")}: {serverError}</p>
              <Button variant="secondary" size="small" onClick={() => { setServerError(null); setServerItems(null); setExtRefreshSeq(seq => seq + 1); }}>
                {t("重试")}
              </Button>
            </div>
          : <CallTable
              calls={effectiveCalls}
              noCallsYet={totalCalls === 0}
              hidePagination={useServerMode || awaitingInitialServer}
              loading={awaitingInitialServer}
              onDetails={(call) => void appStore.openCallDetails(call.call_id)}
            />}
      {useServerMode && serverTotal > 0 && !awaitingInitialServer && (
        <Pagination
          page={serverPage}
          pageCount={Math.max(1, Math.ceil(serverTotal / serverPageSize))}
          pageSize={serverPageSize}
          pageSizes={[20, 50, 100, 200]}
          total={serverTotal}
          onPageChange={setServerPage}
          onPageSizeChange={size => { setServerPageSize(size); setServerPage(1); }}
        />
      )}
    </div>
  </div>;

  return <PageContent
    fixed
    title={<PageTitle title={t("调用")} meta={awaitingInitialServer
      ? ""
      : useServerMode
        ? t("共 {count} 条", { count: totalCalls })
        : truncated
          ? t("显示最新 {loaded} 条（共 {total} 条），每 2 秒刷新", { loaded, total: totalCalls })
          : t("最近 {count} 条实时记录，每 2 秒刷新", { count: loaded })} />}
    contentClassName={styles.pageContent}
    sections={[{ key: "calls", estimatedHeight: 720, content }]}
  />;
}

function Fact({ label, value, title, tone = "none", loading = false }: { label: string; value: string; title?: string; tone?: "none" | "ok" | "warn" | "bad"; loading?: boolean }) {
  return <div className={toolbar.fact} title={loading ? undefined : title}>
    <span className={toolbar.factLabel}>{label}</span>
    {loading
      ? <span className={styles.factSkeleton} aria-hidden="true" />
      : <span className={toolbar.factValue} data-tone={tone}>{value}</span>}
  </div>;
}

/**
 * 统计的是筛选后的那一批，不是全部历史：筛选条和数字在同一屏上，它们必须说同一件事。
 */
function summarize(calls: LlmCall[], pricing: TokenPricingSettings, currency: Currency) {
  const durations = calls.map((call) => call.duration_ms).filter((value): value is number => value !== null);
  const ttfb = calls.map((call) => call.ttfb_ms).filter((value): value is number => value !== null);
  const speeds = calls.map((call) => outputTokensPerSec(call)).filter((value): value is number => value !== null);
  const successful = calls.filter((call) => call.status === "completed").length;
  const tokens = calls.reduce(
    (total, call) => total + (call.total_tokens ?? callInputTokens(call).totalInputTokens + (call.output_tokens ?? 0)),
    0,
  );
  const cache = callsCacheHitSummary(calls);
  let totalCost = 0;
  let pricedCalls = 0;
  for (const call of calls) {
    const estimate = estimateCallCost(call, pricing, currency);
    if (estimate !== null) {
      totalCost += estimate.cost;
      pricedCalls += 1;
    }
  }
  return {
    calls: calls.length,
    successRate: calls.length > 0 ? successful / calls.length : null,
    averageDuration: durations.length > 0 ? durations.reduce((sum, value) => sum + value, 0) / durations.length : null,
    averageTtfb: ttfb.length > 0 ? ttfb.reduce((sum, value) => sum + value, 0) / ttfb.length : null,
    averageSpeed: speeds.length > 0 ? speeds.reduce((sum, value) => sum + value, 0) / speeds.length : null,
    tokens,
    cacheRate: cache.rate,
    cacheReadTokens: cache.readTokens,
    cacheInputTokens: cache.totalInputTokens,
    totalCost: pricedCalls > 0 ? totalCost : null,
    unpricedCalls: calls.length - pricedCalls,
  };
}
