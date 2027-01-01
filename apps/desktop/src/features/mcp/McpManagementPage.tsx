import { Pencil, Plug, Plus, RefreshCw, SearchX } from "lucide-react";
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
import { ToolMatrix, type MatrixRow } from "../extensions/ToolMatrix";
import { McpDiscoveryImportModal } from "./McpDiscoveryImportModal";
import { McpFormModal } from "./McpFormModal";
import styles from "./McpManagementPage.module.scss";

export function McpManagementPage() {
  const message = useMessage();
  const [overview, setOverview] = useState<McpOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const [search, setSearch] = useState("");
  const [onlyDetectedTools, setOnlyDetectedTools] = useState(false);
  const [pendingKeys, setPendingKeys] = useState<Set<string>>(() => new Set());
  const [errorKeys, setErrorKeys] = useState<Map<string, string>>(() => new Map());
  const [formOpen, setFormOpen] = useState(false);
  const [editing, setEditing] = useState<McpServerView | null>(null);
  const [saving, setSaving] = useState(false);
  const [discoverItems, setDiscoverItems] = useState<DiscoveredMcpItem[]>([]);
  const [importOpen, setImportOpen] = useState(false);
  const [importing, setImporting] = useState(false);
  const [deleting, setDeleting] = useState<McpServerView | null>(null);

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
  const visibleTools = useMemo(
    () => (onlyDetectedTools ? allTools.filter((tool) => tool.detected) : allTools),
    [allTools, onlyDetectedTools],
  );

  const query = search.trim().toLowerCase();
  const visibleServers = useMemo(() => {
    if (!query) return servers;
    return servers.filter((server) =>
      [server.id, server.name, server.summary, server.description ?? ""]
        .some((field) => field.toLowerCase().includes(query)),
    );
  }, [query, servers]);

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

  const copyJson = async (server: McpServerView) => {
    try {
      const snippet = JSON.stringify({ mcpServers: { [server.id]: server.server_config } }, null, 2);
      await navigator.clipboard.writeText(snippet);
      message(t("已复制 {name} 的 MCP JSON 配置", { name: server.name }));
    } catch (cause) {
      message.error(cause);
    }
  };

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

  const rows: MatrixRow[] = useMemo(() => visibleServers.map((server) => {
    const moreItems: ActionMenuItem[] = [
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
    return {
      id: server.id,
      title: server.name,
      subtitle: server.summary || server.description || server.transport_type,
      subtitleMono: Boolean(server.summary),
      activeDot: server.enabled_apps.length > 0,
      tags: server.transport_type !== "stdio"
        ? [{ label: server.transport_type.toUpperCase(), tone: "accent" }]
        : undefined,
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
  }), [visibleServers]);

  const unmanagedCount = overview?.unmanaged_count ?? 0;

  return (
    <>
      <PageActions position="right">
        <Button size="small" disabled={loading} onClick={() => void load()}>
          <RefreshCw size={13} strokeWidth={2} className={loading ? controls.spin : undefined} />
          {t("刷新")}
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
                  <span className={toolbar.spacer} />
                  <span className={styles.syncNote}>
                    {t("直接改应用配置里的同名项会被覆盖")}
                  </span>
                </Card>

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
