import { Activity, AlertTriangle, CheckCircle2, Loader2, Pencil, Plug, Plus, RefreshCw, SearchX, ShieldAlert, X } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  type DiscoveredMcpItem,
  type McpOverview,
  type McpServerView,
  type UpsertMcpInput,
} from "../../shared/api";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
import { ActionMenu, type ActionMenuItem } from "../../shared/ui/ActionMenu";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { Checkbox } from "../../shared/ui/Checkbox";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { PageTitle } from "../../shared/ui/PageTitle";
import { SearchInput } from "../../shared/ui/SearchInput";
import { StatusPill } from "../../shared/ui/StatusPill";
import controls from "../../shared/ui/Controls.module.scss";
import { useMessage } from "../../shared/ui/message";
import toolbar from "../../shared/ui/Toolbar.module.scss";
import { DiscoveryBanner } from "../extensions/DiscoveryBanner";
import { ExtensionsEmptyState } from "../extensions/ExtensionsEmptyState";
import { RestoreIgnoredButton } from "../extensions/RestoreIgnoredButton";
import { ToolMatrix, type MatrixRow } from "../extensions/ToolMatrix";
import { McpDiscoveryImportModal } from "./McpDiscoveryImportModal";
import { McpFormModal } from "./McpFormModal";
import { formatConnectivityDetail, formatConnectivityLatency } from "./connectivityText";
import { useMcpConnectivity } from "./useMcpConnectivity";
import styles from "./McpManagementPage.module.scss";

export function McpManagementPage() {
  const message = useMessage();
  const [overview, setOverview] = useState<McpOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState("");
  const [onlyDetectedTools, setOnlyDetectedTools] = useState(false);
  const [onlyIssues, setOnlyIssues] = useState(false);
  const [pendingKeys, setPendingKeys] = useState<Set<string>>(() => new Set());
  const [errorKeys, setErrorKeys] = useState<Map<string, string>>(() => new Map());
  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState<McpServerView | null>(null);
  const [saving, setSaving] = useState(false);
  const [discoverItems, setDiscoverItems] = useState<DiscoveredMcpItem[]>([]);
  const [importOpen, setImportOpen] = useState(false);
  const [importing, setImporting] = useState(false);
  const [deleting, setDeleting] = useState<McpServerView | null>(null);
  const [restoringIgnored, setRestoringIgnored] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const data = await api.mcpOverview();
      setOverview(data);
    } catch (cause) {
      message.error(cause);
    } finally {
      setLoading(false);
    }
  }, [message]);

  useEffect(() => {
    void load();
  }, [load]);

  const servers = overview?.servers ?? [];
  const allTools = overview?.tools ?? [];
  const connectivity = useMcpConnectivity(servers, {
    onSingleComplete: (server, result) => {
      const detail = formatConnectivityDetail(result);
      const text = `${server.name}: ${detail}`;
      if (result.status === "connected") {
        message(text, { duration: 3_200 });
      } else if (result.status === "auth_required") {
        message(text, { tone: "error", duration: 5_000 });
      } else if (result.status === "failed") {
        message.error(text, { duration: 6_000 });
      }
    },
    onBatchComplete: (doneSummary) => {
      const issueCount = doneSummary.auth_required + doneSummary.failed;
      if (issueCount === 0 && doneSummary.connected > 0) {
        setOnlyIssues(false);
        message(t("全部 {count} 个 MCP 服务连通正常", { count: doneSummary.connected }), { duration: 3_200 });
      } else if (issueCount > 0) {
        message.error(
          t("连通性测试完成：已连通 {ok}，需认证 {auth}，失败 {failed}", {
            ok: doneSummary.connected,
            auth: doneSummary.auth_required,
            failed: doneSummary.failed,
          }),
          { duration: 6_000 },
        );
      }
    },
    onBatchCancelled: (done, total) => {
      message(t("已取消测试（已完成 {done}/{total}）", { done, total }), { duration: 3_500 });
    },
    onError: (cause) => message.error(cause),
  });

  useEffect(() => {
    if (onlyIssues && !connectivity.stats.hasIssues) {
      setOnlyIssues(false);
    }
  }, [connectivity.stats.hasIssues, onlyIssues]);

  const visibleTools = useMemo(
    () => (onlyDetectedTools ? allTools.filter((tool) => tool.detected) : allTools),
    [allTools, onlyDetectedTools],
  );

  const query = search.trim().toLowerCase();
  const visibleServers = useMemo(() => {
    return servers.filter((server) => {
      if (onlyIssues) {
        const st = connectivity.states[server.id]?.state;
        if (st !== "failed" && st !== "auth_required") return false;
      }
      if (!query) return true;
      return [server.id, server.name, server.summary, server.description ?? ""]
        .some((field) => field.toLowerCase().includes(query));
    });
  }, [connectivity.states, onlyIssues, query, servers]);

  const handleToggle = async (serverId: string, toolId: string, enabled: boolean) => {
    const key = `${serverId}::${toolId}`;
    setPendingKeys((prev) => new Set(prev).add(key));
    setErrorKeys((prev) => {
      const next = new Map(prev);
      next.delete(key);
      return next;
    });
    try {
      const res = await api.toggleMcpApp(serverId, toolId, enabled);
      setOverview((prev) =>
        prev
          ? {
              ...prev,
              servers: prev.servers.map((s) => (s.id === serverId ? res.server : s)),
            }
          : prev,
      );
    } catch (cause) {
      const text = cause instanceof Error ? cause.message : String(cause);
      setErrorKeys((prev) => new Map(prev).set(key, text));
      message.error(text);
    } finally {
      setPendingKeys((prev) => {
        const next = new Set(prev);
        next.delete(key);
        return next;
      });
    }
  };

  const handleBulkToggle = async (toolId: string, serverIds: string[], enabled: boolean) => {
    try {
      const result = await api.bulkToggleMcp(toolId, serverIds, enabled);
      await load();
      if (result.failed.length > 0) {
        message.error(t("已更新 {count} 项，失败 {failed} 项：{detail}", {
          count: result.updated,
          failed: result.failed.length,
          detail: result.failed[0],
        }));
      } else {
        message(enabled
          ? t("已为该工具启用 {count} 个 MCP", { count: result.updated })
          : t("已为该工具停用 {count} 个 MCP", { count: result.updated }));
      }
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleSave = async (input: UpsertMcpInput) => {
    setSaving(true);
    try {
      await api.upsertMcp(input);
      setFormOpen(false);
      setEditing(null);
      await load();
      message(editing ? t("MCP 配置已保存并同步") : t("已添加 MCP 服务"));
    } finally {
      setSaving(false);
    }
  };

  const openImport = async () => {
    try {
      const items = await api.discoverMcp(false);
      const candidates = items.filter((item) => !item.already_managed);
      setDiscoverItems(candidates);
      if (candidates.length === 0) {
        message(t("没有待导入的新 MCP 配置"));
        await load();
        return;
      }
      setImportOpen(true);
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleIgnoreAll = async () => {
    try {
      const items = await api.discoverMcp(false);
      const ids = items.filter((item) => !item.already_managed).map((item) => item.id);
      if (ids.length > 0) await api.ignoreMcp(ids);
      await load();
      message(t("已忽略当前未纳入管理的 MCP 提示"));
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleRestoreIgnored = async () => {
    setRestoringIgnored(true);
    try {
      await api.clearIgnoredMcp();
      await load();
      message(t("已恢复忽略的 MCP 提示"));
    } catch (cause) {
      message.error(cause);
    } finally {
      setRestoringIgnored(false);
    }
  };

  const handleImport = async (ids: string[]) => {
    setImporting(true);
    try {
      const result = await api.importMcp(ids);
      setImportOpen(false);
      await load();
      if (result.skipped.length > 0) {
        message(t("导入 {imported} 项、合并 {merged} 项，跳过 {skipped} 项", {
          imported: result.imported,
          merged: result.merged,
          skipped: result.skipped.length,
        }), { duration: 5000 });
      } else {
        message(t("已导入 {imported} 项 MCP 配置", { imported: result.imported + result.merged }));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setImporting(false);
    }
  };

  const copyJson = useCallback(async (server: McpServerView) => {
    try {
      const snippet = JSON.stringify({ mcpServers: { [server.id]: server.server_config } }, null, 2);
      await navigator.clipboard.writeText(snippet);
      message(t("已复制 {name} 的 MCP JSON 配置", { name: server.name }));
    } catch (cause) {
      message.error(cause);
    }
  }, [message]);

  const confirmDelete = async () => {
    if (!deleting) return;
    try {
      await api.removeMcp(deleting.id, true);
      setDeleting(null);
      await load();
      message(t("已删除 MCP 并同步从各工具移除"));
    } catch (cause) {
      message.error(cause);
    }
  };

  const { states: connStates, checkServer: runCheckServer, cancelServer: runCancelServer } = connectivity;
  const rows: MatrixRow[] = useMemo(() => visibleServers.map((server) => {
    const conn = connStates[server.id];
    const connState = conn?.state ?? "unchecked";
    const isChecking = connState === "checking";
    const connDetail =
      connState === "connected" || connState === "auth_required" || connState === "failed"
        ? formatConnectivityDetail({
            status: connState,
            latency_ms: conn.latencyMs ?? 0,
            server_name: conn.serverName,
            server_version: conn.serverVersion,
            reason_code: conn.reasonCode,
            http_status: conn.httpStatus,
          })
        : undefined;
    const moreItems: ActionMenuItem[] = [
      {
        id: "probe",
        label: isChecking ? t("取消测试") : t("测试连通性"),
        onSelect: () => {
          if (isChecking) runCancelServer(server.id);
          else runCheckServer(server);
        },
      },
      {
        id: "copy",
        label: t("复制 JSON"),
        onSelect: () => void copyJson(server),
      },
      {
        id: "edit",
        label: t("编辑配置"),
        onSelect: () => {
          setEditing(server);
          setFormOpen(true);
        },
      },
      {
        id: "delete",
        label: t("删除并移除同步"),
        onSelect: () => setDeleting(server),
      },
    ];
    const tags: NonNullable<MatrixRow["tags"]> = [];
    if (server.transport_type !== "stdio") {
      tags.push({ label: server.transport_type.toUpperCase(), tone: "accent" });
    }
    if (connState === "checking") {
      tags.push({ label: t("检测中"), tone: "accent", tooltip: t("正在执行 MCP initialize 握手探测…") });
    } else if (connState === "connected") {
      tags.push({
        label: formatConnectivityLatency(conn.latencyMs ?? 0),
        tone: "ok",
        mono: true,
        tooltip: connDetail,
      });
    } else if (connState === "auth_required") {
      tags.push({ label: t("需认证"), tone: "warn", tooltip: connDetail });
    } else if (connState === "failed") {
      tags.push({ label: t("失败"), tone: "bad", tooltip: connDetail });
    }
    const dotTone: MatrixRow["dotTone"] =
      connState === "checking"
        ? "checking"
        : connState === "connected"
          ? "ok"
          : connState === "auth_required"
            ? "warn"
            : connState === "failed"
              ? "bad"
              : server.enabled_apps.length > 0
                ? "ok"
                : "idle";
    return {
      id: server.id,
      title: server.name,
      subtitle: server.summary || server.description || server.transport_type,
      subtitleMono: Boolean(server.summary),
      dotTone,
      dotTooltip: connDetail ?? (server.enabled_apps.length > 0 ? t("已同步到工具（未检测连通性）") : t("未启用到任何工具")),
      tags: tags.length > 0 ? tags : undefined,
      enabledApps: server.enabled_apps,
      isCellDisabled: (tool) =>
        server.transport_type === "sse" && !tool.supports_sse
          ? t("{tool} 不支持 SSE 传输", { tool: tool.label })
          : null,
      actions: (
        <>
          <button
            type="button"
            className={controls.iconButton}
            aria-label={t("编辑")}
            onClick={() => {
              setEditing(server);
              setFormOpen(true);
            }}
          >
            <Pencil size={14} strokeWidth={1.9} />
          </button>
          <ActionMenu
            quiet
            label={t("更多操作")}
            icon={{ body: '<circle cx="12" cy="12" r="1"/><circle cx="19" cy="12" r="1"/><circle cx="5" cy="12" r="1"/>', width: 24, height: 24 }}
            items={moreItems}
          />
        </>
      ),
    };
  }), [connStates, copyJson, runCancelServer, runCheckServer, visibleServers]);

  const unmanagedCount = overview?.unmanaged_count ?? 0;
  const ignoredCount = overview?.ignored_count ?? 0;
  const summary = connectivity.summary;
  const summaryTotal = summary ? summary.connected + summary.auth_required + summary.failed : 0;
  const summaryHasIssues = summary ? summary.auth_required + summary.failed > 0 : false;
  const summaryTone = summary
    ? summary.failed > 0
      ? "bad"
      : summary.auth_required > 0
        ? "warn"
        : "ok"
    : "ok";

  return (
    <>
      <PageActions position="right">
        <Button size="small" disabled={loading} onClick={() => void load()}>
          <RefreshCw size={13} strokeWidth={2} className={loading ? controls.spin : undefined} />
          {t("刷新")}
        </Button>
        <Button
          size="small"
          disabled={!connectivity.checking && !connectivity.canCheckAll}
          title={!connectivity.canCheckAll && !connectivity.checking ? t("请先至少为 1 个服务勾选同步工具，或在行尾菜单单独测试") : undefined}
          onClick={() => {
            if (connectivity.checking) connectivity.cancelAll();
            else connectivity.checkAll();
          }}
        >
          {connectivity.checking ? (
            <>
              <Loader2 size={13} strokeWidth={2.2} className={controls.spin} />
              {connectivity.progress
                ? t("停止测试 ({done}/{total})", { done: connectivity.progress.done, total: connectivity.progress.total })
                : t("停止测试")}
            </>
          ) : (
            <>
              <Activity size={13} strokeWidth={2} />
              {t("测试连通性")}
            </>
          )}
        </Button>
        <Button
          variant="primary"
          size="small"
          onClick={() => {
            setEditing(null);
            setFormOpen(true);
          }}
        >
          <Plus size={14} strokeWidth={2.2} />
          {t("添加 MCP")}
        </Button>
      </PageActions>
      <PageContent
        title={
          <PageTitle
            title="MCP"
            status={<StatusPill tone={servers.length > 0 ? "ok" : "idle"}>{t("{count} 个服务", { count: servers.length })}</StatusPill>}
            meta={t("统一管理 Model Context Protocol 服务，勾选即同步到各 AI 工具")}
          />
        }
        sections={[
          {
            key: "mcp-main",
            estimatedHeight: 460,
            content: (
              <div className={styles.page}>
                <Card className={styles.toolbarCard}>
                  <SearchInput
                    className={styles.search}
                    value={search}
                    onValueChange={setSearch}
                    ariaLabel={t("搜索 MCP")}
                    placeholder={t("搜索名称、命令或地址…")}
                  />
                  <span className={styles.toolbarDivider} aria-hidden="true" />
                  <Checkbox
                    checked={onlyDetectedTools}
                    label={t("仅显示已安装工具")}
                    onChange={setOnlyDetectedTools}
                  />
                  <span className={toolbar.count}>
                    {t("{count} 个 MCP", { count: visibleServers.length })}
                  </span>
                  <RestoreIgnoredButton
                    count={ignoredCount}
                    busy={restoringIgnored}
                    onClick={() => void handleRestoreIgnored()}
                  />
                  {connectivity.stats.hasResults && (
                    <div className={styles.probeStats}>
                      {connectivity.stats.connected > 0 && (
                        <StatusPill tone="ok">{t("已连通 {count}", { count: connectivity.stats.connected })}</StatusPill>
                      )}
                      {connectivity.stats.authRequired > 0 && (
                        <StatusPill tone="warn">{t("需认证 {count}", { count: connectivity.stats.authRequired })}</StatusPill>
                      )}
                      {connectivity.stats.failed > 0 && (
                        <StatusPill tone="bad">{t("失败 {count}", { count: connectivity.stats.failed })}</StatusPill>
                      )}
                    </div>
                  )}
                  <span className={toolbar.spacer} />
                  <span className={styles.syncNote}>
                    {t("直接改应用配置里的同名项会被覆盖")}
                  </span>
                </Card>

                {summary && summaryTotal > 0 && (
                  <div
                    className={styles.probeBanner}
                    data-tone={summaryTone}
                    role={summary.failed > 0 ? "alert" : "status"}
                  >
                    <span className={styles.probeBannerIcon} aria-hidden="true">
                      {summary.failed > 0
                        ? <AlertTriangle size={15} strokeWidth={2} />
                        : summary.auth_required > 0
                          ? <ShieldAlert size={15} strokeWidth={2} />
                          : <CheckCircle2 size={15} strokeWidth={2} />}
                    </span>
                    <span className={styles.probeBannerText}>
                      {summaryHasIssues
                        ? t("连通性测试完成：{ok} 个已连通，{auth} 个需认证，{failed} 个失败。悬停行内状态胶囊可查看详情与排查建议。", {
                            ok: summary.connected,
                            auth: summary.auth_required,
                            failed: summary.failed,
                          })
                        : t("全部 {count} 个已启用 MCP 服务连通正常，均已完成 initialize 握手。", {
                            count: summary.connected,
                          })}
                    </span>
                    <div className={styles.probeBannerActions}>
                      {connectivity.stats.hasIssues && (
                        <>
                          <button
                            type="button"
                            className={styles.probeBannerBtn}
                            onClick={() => setOnlyIssues((prev) => !prev)}
                          >
                            {onlyIssues ? t("显示全部") : t("仅看异常")}
                          </button>
                          <button
                            type="button"
                            className={styles.probeBannerBtn}
                            disabled={connectivity.checking}
                            onClick={() => connectivity.retryIssues()}
                          >
                            {t("重试异常")}
                          </button>
                        </>
                      )}
                      <button
                        type="button"
                        className={styles.probeBannerClose}
                        aria-label={t("关闭提示")}
                        onClick={connectivity.dismissSummary}
                      >
                        <X size={14} strokeWidth={2} />
                      </button>
                    </div>
                  </div>
                )}

                {unmanagedCount > 0 && (
                  <DiscoveryBanner
                    title={t("本机有 {count} 个 MCP 尚未纳入 BYOK 管理。", { count: unmanagedCount })}
                    detail={t("发现过程只读取各应用的用户级配置，点击导入后才会加入统一管理。")}
                    primaryLabel={t("查看并导入")}
                    ignoreLabel={t("忽略")}
                    onPrimary={() => void openImport()}
                    onIgnore={() => void handleIgnoreAll()}
                  />
                )}

                {!loading && visibleServers.length === 0 ? (
                  <ExtensionsEmptyState
                    icon={query ? SearchX : Plug}
                    title={query ? t("没有匹配的 MCP 服务") : t("还没有纳管的 MCP 服务")}
                    description={
                      query
                        ? t("换个关键词或清空搜索框。")
                        : unmanagedCount > 0
                          ? t("上方已检测到本机现有 MCP，点击「查看并导入」即可统一管理，或手动添加新服务。")
                          : t("点击右上角「添加 MCP」创建 stdio / http / sse 服务并同步到各工具。")
                    }
                  />
                ) : (
                  <ToolMatrix
                    nameHeader={t("名称")}
                    rows={rows}
                    tools={visibleTools}
                    pendingKeys={pendingKeys}
                    errorKeys={errorKeys}
                    onToggle={(rowId, toolId, next) => void handleToggle(rowId, toolId, next)}
                    onBulkToggle={(toolId, rowIds, next) => void handleBulkToggle(toolId, rowIds, next)}
                  />
                )}
              </div>
            ),
          },
        ]}
      />

      <McpFormModal
        open={formOpen}
        editing={editing}
        tools={allTools}
        busy={saving}
        onClose={() => {
          setFormOpen(false);
          setEditing(null);
        }}
        onSubmit={handleSave}
      />
      <McpDiscoveryImportModal
        open={importOpen}
        items={discoverItems}
        busy={importing}
        onClose={() => setImportOpen(false)}
        onImport={handleImport}
      />
      <ConfirmDialog
        open={deleting !== null}
        destructive
        title={t("删除 MCP 服务")}
        confirmLabel={t("确认删除")}
        onCancel={() => setDeleting(null)}
        onConfirm={() => void confirmDelete()}
      >
        <p>{t("将删除「{name}」，并从已启用的 AI 工具配置中移除该条目。", { name: deleting?.name ?? "" })}</p>
      </ConfirmDialog>
    </>
  );
}
