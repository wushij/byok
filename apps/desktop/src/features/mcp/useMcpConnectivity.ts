import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type McpConnectivityReason,
  type McpConnectivityResult,
  type McpConnectivitySummary,
  type McpServerView,
} from "../../shared/api";

export type McpConnectionState =
  | "unchecked"
  | "checking"
  | "connected"
  | "auth_required"
  | "failed";

export interface McpConnectionEntry {
  configSnapshot: string;
  state: McpConnectionState;
  latencyMs?: number;
  serverName?: string;
  serverVersion?: string;
  reasonCode?: McpConnectivityReason;
  httpStatus?: number;
}

export interface McpConnectivityCallbacks {
  onSingleComplete?: (server: McpServerView, result: McpConnectivityResult) => void;
  onBatchComplete?: (summary: McpConnectivitySummary, total: number) => void;
  onBatchCancelled?: (done: number, total: number) => void;
  onError?: (cause: unknown) => void;
}

interface ActiveBatch {
  id: number;
  serverBatchId: string | null;
  controller: AbortController;
  targets: string[];
  cancelled: boolean;
}

function configSnapshotOf(server: Pick<McpServerView, "server_config">): string {
  return JSON.stringify(server.server_config ?? {});
}

/**
 * MCP 连通性探测状态管理 Hook：
 * - 仅响应用户显式点击（绝不在挂载、聚焦或轮询时自动拉起子进程）；
 * - 世代号防乱序覆盖，同一配置在途时不重复启动探测；
 * - 连接配置发生变化后自动将对应条目重置为未检测；
 * - 切页卸载时立即中止在途 SSE 流并通知服务端终结子进程树。
 */
export function useMcpConnectivity(
  servers: McpServerView[],
  callbacks: McpConnectivityCallbacks = {},
) {
  const [results, setResults] = useState<Record<string, McpConnectionEntry>>({});
  const [progress, setProgress] = useState<{ done: number; total: number } | null>(null);
  const [summary, setSummary] = useState<McpConnectivitySummary | null>(null);
  const [summaryDismissed, setSummaryDismissed] = useState(false);

  const mountedRef = useRef(true);
  const progressRef = useRef<{ done: number; total: number } | null>(null);
  const generationRef = useRef(0);
  const latestGenByServerRef = useRef<Record<string, number>>({});
  const runningConfigRef = useRef<Map<string, string>>(new Map());
  const activeBatchesRef = useRef<Set<ActiveBatch>>(new Set());
  const callbacksRef = useRef(callbacks);
  callbacksRef.current = callbacks;
  const serversRef = useRef(servers);
  serversRef.current = servers;

  const cancelBatch = useCallback((batch: ActiveBatch, resetPending: boolean) => {
    if (batch.cancelled) return;
    batch.cancelled = true;
    batch.controller.abort();
    if (batch.serverBatchId) {
      void api.cancelMcpConnectivity(batch.serverBatchId).catch(() => {});
    }
    if (resetPending && mountedRef.current) {
      setResults((prev) => {
        const next = { ...prev };
        for (const id of batch.targets) {
          if (latestGenByServerRef.current[id] === batch.id && next[id]?.state === "checking") {
            runningConfigRef.current.delete(id);
            delete next[id];
          }
        }
        return next;
      });
    }
  }, []);

  const cancelAllInternal = useCallback((notify: boolean) => {
    const batches = [...activeBatchesRef.current];
    activeBatchesRef.current.clear();
    if (batches.length === 0) return;
    let total = 0;
    for (const batch of batches) {
      total += batch.targets.length;
      cancelBatch(batch, true);
    }
    if (mountedRef.current) {
      const done = progressRef.current?.done ?? 0;
      progressRef.current = null;
      setProgress(null);
      if (notify && total > 0) {
        callbacksRef.current.onBatchCancelled?.(done, total);
      }
    }
  }, [cancelBatch]);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      for (const batch of activeBatchesRef.current) {
        batch.cancelled = true;
        batch.controller.abort();
        if (batch.serverBatchId) {
          void api.cancelMcpConnectivity(batch.serverBatchId).catch(() => {});
        }
      }
      activeBatchesRef.current.clear();
      runningConfigRef.current.clear();
    };
  }, []);

  const runTargets = useCallback((targetServers: McpServerView[], options: { isBatch: boolean; includeDisabled: boolean }) => {
    const filtered: Array<{ server: McpServerView; config: string }> = [];
    for (const server of targetServers) {
      const config = configSnapshotOf(server);
      if (!options.isBatch && runningConfigRef.current.get(server.id) === config) {
        continue;
      }
      filtered.push({ server, config });
    }
    if (filtered.length === 0) return;

    const generation = ++generationRef.current;
    const serverById = new Map(filtered.map(({ server }) => [server.id, server]));
    const configById = new Map(filtered.map(({ server, config }) => [server.id, config]));
    const targets = filtered.map(({ server }) => server.id);

    for (const id of targets) {
      latestGenByServerRef.current[id] = generation;
      runningConfigRef.current.set(id, configById.get(id)!);
    }

    const batch: ActiveBatch = {
      id: generation,
      serverBatchId: null,
      controller: new AbortController(),
      targets,
      cancelled: false,
    };
    activeBatchesRef.current.add(batch);

    setResults((prev) => {
      const next = { ...prev };
      for (const id of targets) {
        next[id] = { configSnapshot: configById.get(id)!, state: "checking" };
      }
      return next;
    });

    let completed = 0;
    const settledIds = new Set<string>();
    const clearUnsettledChecking = () => {
      const unsettled = targets.filter(
        (id) => !settledIds.has(id) && latestGenByServerRef.current[id] === generation,
      );
      if (unsettled.length === 0 || !mountedRef.current) return;
      setResults((prev) => {
        let changed = false;
        const next = { ...prev };
        for (const id of unsettled) {
          if (next[id]?.state === "checking") {
            delete next[id];
            changed = true;
          }
        }
        return changed ? next : prev;
      });
    };

    if (options.isBatch) {
      setSummary(null);
      setSummaryDismissed(false);
      progressRef.current = { done: 0, total: targets.length };
      setProgress({ done: 0, total: targets.length });
    }

    const settle = (result: McpConnectivityResult) => {
      if (batch.cancelled || latestGenByServerRef.current[result.server_id] !== generation) return;
      settledIds.add(result.server_id);
      runningConfigRef.current.delete(result.server_id);
      if (result.status === "cancelled") {
        if (mountedRef.current) {
          setResults((prev) => {
            const next = { ...prev };
            delete next[result.server_id];
            return next;
          });
        }
        return;
      }
      const mappedState: McpConnectionState =
        result.status === "connected"
          ? "connected"
          : result.status === "auth_required"
            ? "auth_required"
            : "failed";
      if (mountedRef.current) {
        setResults((prev) => ({
          ...prev,
          [result.server_id]: {
            configSnapshot: configById.get(result.server_id) ?? "",
            state: mappedState,
            latencyMs: result.latency_ms,
            serverName: result.server_name,
            serverVersion: result.server_version,
            reasonCode: result.reason_code,
            httpStatus: result.http_status,
          },
        }));
      }
      completed += 1;
      if (options.isBatch && mountedRef.current) {
        progressRef.current = { done: completed, total: targets.length };
        setProgress({ done: completed, total: targets.length });
      } else if (!options.isBatch && mountedRef.current) {
        const srv = serverById.get(result.server_id) ?? serversRef.current.find((s) => s.id === result.server_id);
        if (srv) callbacksRef.current.onSingleComplete?.(srv, result);
      }
    };

    void api.checkMcpConnectivity(
      { server_ids: targets, include_disabled: options.includeDisabled },
      {
        onStarted: (started) => {
          batch.serverBatchId = started.batch_id;
          if (batch.cancelled) {
            void api.cancelMcpConnectivity(started.batch_id).catch(() => {});
          }
        },
        onResult: settle,
        onDone: (doneSummary) => {
          if (batch.cancelled || !mountedRef.current) return;
          // 服务端可能因启用列表变化或已删除而跳过个别目标，统一收敛残留 checking 条目。
          clearUnsettledChecking();
          if (options.isBatch) {
            progressRef.current = null;
            setProgress(null);
            setSummary(doneSummary);
            setSummaryDismissed(false);
            callbacksRef.current.onBatchComplete?.(doneSummary, targets.length);
          }
        },
      },
      batch.controller.signal,
    ).catch((cause) => {
      if (batch.cancelled || !mountedRef.current) return;
      for (const id of targets) {
        if (latestGenByServerRef.current[id] === generation && runningConfigRef.current.has(id)) {
          settledIds.add(id);
          runningConfigRef.current.delete(id);
          setResults((prev) => (prev[id]?.state === "checking"
            ? {
                ...prev,
                [id]: {
                  configSnapshot: configById.get(id) ?? "",
                  state: "failed",
                  reasonCode: "dns_or_connect",
                },
              }
            : prev));
        }
      }
      if (options.isBatch) {
        progressRef.current = null;
        setProgress(null);
      }
      callbacksRef.current.onError?.(cause);
    }).finally(() => {
      activeBatchesRef.current.delete(batch);
      if (!batch.cancelled) {
        clearUnsettledChecking();
        if (options.isBatch && mountedRef.current && activeBatchesRef.current.size === 0) {
          progressRef.current = null;
          setProgress(null);
        }
      }
      for (const id of targets) {
        if (latestGenByServerRef.current[id] === generation) {
          runningConfigRef.current.delete(id);
        }
      }
    });
  }, []);

  /** 默认测试全部至少启用了 1 个工具的 MCP 服务（替换正在进行的旧批次）。 */
  const checkAll = useCallback(() => {
    cancelAllInternal(false);
    const enabled = serversRef.current.filter((server) => server.enabled_apps.length > 0);
    runTargets(enabled, { isBatch: true, includeDisabled: false });
  }, [cancelAllInternal, runTargets]);

  /** 测试单个服务（允许测试未勾选任何工具的服务）。 */
  const checkServer = useCallback((server: McpServerView) => {
    runTargets([server], { isBatch: false, includeDisabled: true });
  }, [runTargets]);

  /** 仅重试当前结果中处于失败或需认证状态的服务。 */
  const retryIssues = useCallback(() => {
    cancelAllInternal(false);
    const issueServers = serversRef.current.filter((server) => {
      const entry = results[server.id];
      return (
        entry
        && entry.configSnapshot === configSnapshotOf(server)
        && (entry.state === "failed" || entry.state === "auth_required")
      );
    });
    if (issueServers.length > 0) {
      runTargets(issueServers, { isBatch: true, includeDisabled: true });
    }
  }, [cancelAllInternal, results, runTargets]);

  const cancelAll = useCallback(() => {
    cancelAllInternal(true);
  }, [cancelAllInternal]);

  const cancelServer = useCallback((serverId: string) => {
    for (const batch of [...activeBatchesRef.current]) {
      if (batch.targets.includes(serverId) && batch.targets.length === 1) {
        activeBatchesRef.current.delete(batch);
        cancelBatch(batch, true);
      }
    }
  }, [cancelBatch]);

  const states = useMemo(() => {
    const out: Record<string, McpConnectionEntry> = {};
    for (const server of servers) {
      const entry = results[server.id];
      if (!entry || entry.configSnapshot !== configSnapshotOf(server)) {
        out[server.id] = { configSnapshot: configSnapshotOf(server), state: "unchecked" };
      } else {
        out[server.id] = entry;
      }
    }
    return out;
  }, [results, servers]);

  const stats = useMemo(() => {
    let connected = 0;
    let authRequired = 0;
    let failed = 0;
    let checkingCount = 0;
    for (const entry of Object.values(states)) {
      if (entry.state === "connected") connected += 1;
      else if (entry.state === "auth_required") authRequired += 1;
      else if (entry.state === "failed") failed += 1;
      else if (entry.state === "checking") checkingCount += 1;
    }
    return {
      connected,
      authRequired,
      failed,
      checkingCount,
      hasResults: connected + authRequired + failed > 0,
      hasIssues: authRequired + failed > 0,
    };
  }, [states]);

  const canCheckAll = useMemo(
    () => servers.some((server) => server.enabled_apps.length > 0),
    [servers],
  );

  return {
    states,
    stats,
    checking: stats.checkingCount > 0,
    progress,
    summary: summaryDismissed ? null : summary,
    canCheckAll,
    checkAll,
    checkServer,
    retryIssues,
    cancelAll,
    cancelServer,
    dismissSummary: () => setSummaryDismissed(true),
  };
}
