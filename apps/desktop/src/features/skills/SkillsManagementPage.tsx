import { AlertTriangle, ExternalLink, Plus, RefreshCw, SearchX, Sparkles, Trash2, X } from "lucide-react";
import { useCallback, useEffect, useId, useMemo, useState, type KeyboardEvent } from "react";
import {
  api,
  type DiscoveredSkillItem,
  type SkillsOverview,
  type SkillView,
} from "../../shared/api";
import { PageActions } from "../../shell/PageActions";
import { PageContent } from "../../shell/layout/PageContent";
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
import { SkillAddModal } from "./SkillAddModal";
import { SkillImportModal } from "./SkillImportModal";
import { SkillRepoPanel } from "./SkillRepoPanel";
import { SkillsShPanel } from "./SkillsShPanel";
import styles from "./SkillsManagementPage.module.scss";

export function SkillsManagementPage() {
  const message = useMessage();
  const [overview, setOverview] = useState<SkillsOverview | null>(null);
  const [loading, setLoading] = useState(true);
  const tabsId = useId();
  const [activeTab, setActiveTab] = useState<"installed" | "repos" | "market">("installed");
  const [visitedTabs, setVisitedTabs] = useState<Set<string>>(() => new Set(["installed"]));
  const [search, setSearch] = useState("");
  const [onlyDetectedTools, setOnlyDetectedTools] = useState(false);
  const [pendingKeys, setPendingKeys] = useState<Set<string>>(() => new Set());
  const [errorKeys, setErrorKeys] = useState<Map<string, string>>(() => new Map());
  const [addOpen, setAddOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [discoverItems, setDiscoverItems] = useState<DiscoveredSkillItem[]>([]);
  const [importOpen, setImportOpen] = useState(false);
  const [importing, setImporting] = useState(false);
  const [importSkipped, setImportSkipped] = useState<string[]>([]);
  const [deleting, setDeleting] = useState<SkillView | null>(null);
  const [checkingUpdates, setCheckingUpdates] = useState(false);
  const [updatableIds, setUpdatableIds] = useState<Set<string>>(() => new Set());
  const [updatingId, setUpdatingId] = useState<string | null>(null);
  const [restoringIgnored, setRestoringIgnored] = useState(false);

  const load = useCallback(async () => {
    setLoading(true);
    try {
      const data = await api.skillsOverview();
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

  const skills = overview?.skills ?? [];
  const repos = overview?.repos ?? [];
  const allTools = overview?.tools ?? [];
  const visibleTools = useMemo(
    () => (onlyDetectedTools ? allTools.filter((tool) => tool.detected) : allTools),
    [allTools, onlyDetectedTools],
  );

  const query = search.trim().toLowerCase();
  const visibleSkills = useMemo(() => {
    if (!query) return skills;
    return skills.filter((skill) =>
      [skill.name, skill.directory, skill.description ?? "", `${skill.repo_owner ?? ""}/${skill.repo_name ?? ""}`]
        .some((field) => field.toLowerCase().includes(query)),
    );
  }, [query, skills]);

  const handleToggle = async (skillId: string, toolId: string, enabled: boolean) => {
    const key = `${skillId}::${toolId}`;
    setPendingKeys((prev) => new Set(prev).add(key));
    setErrorKeys((prev) => {
      const next = new Map(prev);
      next.delete(key);
      return next;
    });
    try {
      const updated = await api.toggleSkillApp(skillId, toolId, enabled);
      setOverview((prev) =>
        prev
          ? {
              ...prev,
              skills: prev.skills.map((s) => (s.id === skillId ? updated : s)),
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

  const handleBulkToggle = async (toolId: string, skillIds: string[], enabled: boolean) => {
    try {
      const result = await api.bulkToggleSkills(toolId, skillIds, enabled);
      await load();
      if (result.failed.length > 0) {
        message.error(t("已更新 {count} 项，失败 {failed} 项：{detail}", {
          count: result.updated,
          failed: result.failed.length,
          detail: result.failed[0],
        }));
      } else {
        message(enabled
          ? t("已为该工具启用 {count} 个 Skill", { count: result.updated })
          : t("已为该工具停用 {count} 个 Skill", { count: result.updated }));
      }
    } catch (cause) {
      message.error(cause);
    }
  };

  const openImport = async () => {
    try {
      const items = await api.discoverLocalSkills(false);
      const candidates = items.filter((item) => !item.already_managed);
      setDiscoverItems(candidates);
      if (candidates.length === 0) {
        message(t("没有待导入的新 Skill"));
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
      const items = await api.discoverLocalSkills(false);
      const dirs = items.filter((item) => !item.already_managed).map((item) => item.directory);
      if (dirs.length > 0) await api.ignoreSkills(dirs);
      await load();
      message(t("已忽略当前未纳入管理的 Skill 提示"));
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleRestoreIgnored = async () => {
    setRestoringIgnored(true);
    try {
      await api.clearIgnoredSkills();
      await load();
      message(t("已恢复忽略的 Skill 提示"));
    } catch (cause) {
      message.error(cause);
    } finally {
      setRestoringIgnored(false);
    }
  };

  const handleImport = async (
    directories: string[],
    options: { conflict_policy: "preserve" | "overwrite" | "skip"; include_shared_sources: boolean },
  ) => {
    setImporting(true);
    try {
      const result = await api.importLocalSkills(directories, options);
      setImportOpen(false);
      await load();
      if (result.skipped.length > 0) {
        setImportSkipped(result.skipped);
        message(t("导入 {imported} 项、合并 {merged} 项，另有 {skipped} 项已跳过（见页面提示）", {
          imported: result.imported,
          merged: result.merged,
          skipped: result.skipped.length,
        }), { duration: 6000 });
      } else {
        setImportSkipped([]);
        message(t("已导入 {count} 个 Skill", { count: result.imported + result.merged }));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setImporting(false);
    }
  };

  const handleCreateLocal = async (input: {
    directory: string;
    name?: string;
    description?: string;
    content?: string;
    enabled_apps: string[];
  }) => {
    setSaving(true);
    try {
      await api.createLocalSkill(input);
      setAddOpen(false);
      await load();
      message(t("已创建本地 Skill"));
    } finally {
      setSaving(false);
    }
  };

  const handleImportPath = async (input: { path: string; enabled_apps: string[] }) => {
    setSaving(true);
    try {
      await api.importLocalSkillPath(input);
      setAddOpen(false);
      await load();
      message(t("已导入本地 Skill"));
    } finally {
      setSaving(false);
    }
  };

  const handleImportZip = async (input: { filename: string; base64: string; enabled_apps: string[] }) => {
    setSaving(true);
    try {
      const result = await api.importLocalSkillZip(input);
      setAddOpen(false);
      await load();
      if (result.skipped.length > 0) {
        setImportSkipped(result.skipped);
        message(t("已导入 {count} 个 Skill，跳过 {skipped} 项", {
          count: result.installed.length,
          skipped: result.skipped.length,
        }), { duration: 6000 });
      } else {
        message(t("已从 Zip 导入 {count} 个 Skill", { count: result.installed.length }));
      }
    } finally {
      setSaving(false);
    }
  };

  const handleCheckUpdates = async () => {
    setCheckingUpdates(true);
    try {
      const results = await api.checkSkillUpdates();
      const next = new Set(results.filter((item) => item.has_update).map((item) => item.id));
      setUpdatableIds(next);
      if (next.size > 0) {
        message(t("发现 {count} 个 Skill 有新版本可用", { count: next.size }));
      } else if (results.length === 0) {
        message(t("当前没有来自仓库的 Skill 需要检查"));
      } else {
        message(t("所有仓库 Skill 均为最新版本"));
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setCheckingUpdates(false);
    }
  };

  const handleUpdateSkill = async (skill: SkillView) => {
    setUpdatingId(skill.id);
    try {
      await api.updateSkill(skill.id);
      setUpdatableIds((prev) => {
        const next = new Set(prev);
        next.delete(skill.id);
        return next;
      });
      await load();
      message(t("已更新 Skill：{name}", { name: skill.name }));
    } catch (cause) {
      message.error(cause);
    } finally {
      setUpdatingId(null);
    }
  };

  const confirmDelete = async () => {
    if (!deleting) return;
    try {
      await api.uninstallSkill(deleting.id, true);
      setDeleting(null);
      await load();
      message(t("已卸载 Skill 并清理各工具链接"));
    } catch (cause) {
      message.error(cause);
    }
  };

  const sharedSkillDirs = useMemo(
    () => new Set(overview?.shared_skill_dirs ?? []),
    [overview?.shared_skill_dirs],
  );

  const rows: MatrixRow[] = useMemo(() => visibleSkills.map((skill) => {
    const hasUpdate = updatableIds.has(skill.id);
    const isRepo = skill.source_kind === "repo";
    const inSharedDir = sharedSkillDirs.has(skill.directory);
    return {
      id: skill.id,
      title: skill.name,
      subtitle: skill.description || skill.directory,
      tags: [
        { label: isRepo ? t("仓库") : t("本地"), tone: isRepo ? "accent" : "default" },
        ...(hasUpdate ? [{ label: t("有更新"), tone: "warn" as const }] : []),
      ],
      enabledApps: skill.enabled_apps,
      isCellShared: (tool) =>
        inSharedDir && tool.detected && tool.reads_shared_skills
          ? t("{tool} 当前通过 ~/.agents/skills 共享生效；点击可同步到其独立目录", { tool: tool.label })
          : null,
      actions: (
        <>
          {hasUpdate && (
            <button
              type="button"
              className={controls.iconButton}
              aria-label={t("更新 Skill")}
              disabled={updatingId === skill.id}
              onClick={() => void handleUpdateSkill(skill)}
            >
              <RefreshCw size={13} strokeWidth={2} className={updatingId === skill.id ? controls.spin : undefined} />
            </button>
          )}
          {skill.readme_url && (
            <button
              type="button"
              className={controls.iconButton}
              aria-label={t("查看仓库")}
              onClick={() => void api.openExternalUrl(skill.readme_url!)}
            >
              <ExternalLink size={13} strokeWidth={1.9} />
            </button>
          )}
          <button
            type="button"
            className={`${controls.iconButton} ${controls.danger}`}
            aria-label={t("卸载 Skill")}
            onClick={() => setDeleting(skill)}
          >
            <Trash2 size={14} strokeWidth={1.9} />
          </button>
        </>
      ),
    };
  }), [sharedSkillDirs, updatableIds, updatingId, visibleSkills]);

  const unmanagedCount = overview?.unmanaged_count ?? 0;
  const ignoredCount = overview?.ignored_count ?? 0;

  const installedTabContent = (
    <div className={styles.page}>
      <Card className={styles.toolbarCard}>
        <SearchInput
          className={styles.search}
          value={search}
          onValueChange={setSearch}
          ariaLabel={t("搜索 Skill")}
          placeholder={t("搜索名称、目录、描述或仓库…")}
        />
        <span className={styles.toolbarDivider} aria-hidden="true" />
        <Checkbox
          checked={onlyDetectedTools}
          label={t("仅显示已安装工具")}
          onChange={setOnlyDetectedTools}
        />
        <span className={toolbar.count}>{t("{count} 个 Skill", { count: visibleSkills.length })}</span>
        <RestoreIgnoredButton
          count={ignoredCount}
          busy={restoringIgnored}
          onClick={() => void handleRestoreIgnored()}
        />
        <span className={toolbar.spacer} />
        {overview?.ssot_dir && (
          <span className={styles.ssotNote} title={overview.ssot_dir}>
            {overview.ssot_dir}
          </span>
        )}
      </Card>

      {importSkipped.length > 0 && (
        <div className={styles.resultAlert} role="alert">
          <div className={styles.resultAlertHead}>
            <div className={styles.resultAlertTitle}>
              <AlertTriangle size={15} strokeWidth={2} aria-hidden="true" />
              <span>{t("上次导入有 {count} 项被跳过", { count: importSkipped.length })}</span>
            </div>
            <button
              type="button"
              className={controls.iconButton}
              aria-label={t("关闭提示")}
              onClick={() => setImportSkipped([])}
            >
              <X size={14} strokeWidth={2} />
            </button>
          </div>
          <ul className={styles.resultAlertList}>
            {importSkipped.map((line) => (
              <li key={line}>{line}</li>
            ))}
          </ul>
        </div>
      )}

      {unmanagedCount > 0 && (
        <DiscoveryBanner
          title={t("本机有 {count} 个 Skill 不在 BYOK 管理中。", { count: unmanagedCount })}
          detail={t("导入时会复制到统一目录并按原工具位置自动勾选。")}
          primaryLabel={t("查看并导入")}
          ignoreLabel={t("忽略")}
          onPrimary={() => void openImport()}
          onIgnore={() => void handleIgnoreAll()}
        />
      )}

      {!loading && visibleSkills.length === 0 ? (
        <ExtensionsEmptyState
          icon={query ? SearchX : Sparkles}
          title={query ? t("没有匹配的 Skill") : t("还没有纳管的 Skill")}
          description={
            query
              ? t("换个关键词或清空搜索框。")
              : unmanagedCount > 0
                ? t("上方已检测到本机现有 Skill，点击「查看并导入」即可统一管理。")
                : t("可通过右上角「添加 Skill」新建/导入本地 Skill，或在「仓库」标签中从 Git 仓库安装。")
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
  );

  const selectTab = (next: "installed" | "repos" | "market") => {
    setActiveTab(next);
    setVisitedTabs((prev) => (prev.has(next) ? prev : new Set(prev).add(next)));
  };

  const tabItems: Array<{ id: "installed" | "repos" | "market"; label: string }> = [
    { id: "installed", label: `${t("已安装")} ${skills.length}` },
    { id: "repos", label: `${t("仓库")} ${repos.length}` },
    { id: "market", label: "skills.sh" },
  ];

  const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const offset = event.key === "ArrowRight" ? 1 : -1;
    const nextIndex = (index + offset + tabItems.length) % tabItems.length;
    selectTab(tabItems[nextIndex].id);
    event.currentTarget.parentElement
      ?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[nextIndex]
      ?.focus();
  };

  return (
    <>
      <PageActions position="right">
        <Button size="small" disabled={checkingUpdates} onClick={() => void handleCheckUpdates()}>
          <RefreshCw size={13} strokeWidth={2} className={checkingUpdates ? controls.spin : undefined} />
          {t("检查更新")}
        </Button>
        <Button variant="primary" size="small" onClick={() => setAddOpen(true)}>
          <Plus size={14} strokeWidth={2.2} />
          {t("添加 Skill")}
        </Button>
      </PageActions>
      <PageContent
        title={
          <PageTitle
            title="Skills"
            status={<StatusPill tone={skills.length > 0 ? "ok" : "idle"}>{t("{count} 个已安装", { count: skills.length })}</StatusPill>}
            meta={t("统一目录托管技能包，勾选即通过符号链接或目录联接同步至各工具")}
          />
        }
        sections={[
          {
            key: "skills-main",
            estimatedHeight: 460,
            content: (
              <div className={styles.tabsCard}>
                <div className={styles.tabBar} role="tablist" aria-label={t("Skills 分类")}>
                  {tabItems.map((tab, index) => {
                    const selected = activeTab === tab.id;
                    return (
                      <button
                        key={tab.id}
                        id={`${tabsId}-tab-${tab.id}`}
                        type="button"
                        role="tab"
                        className={styles.tab}
                        aria-selected={selected}
                        aria-controls={`${tabsId}-panel-${tab.id}`}
                        tabIndex={selected ? 0 : -1}
                        onClick={() => selectTab(tab.id)}
                        onKeyDown={(event) => onTabKeyDown(event, index)}
                      >
                        {tab.label}
                      </button>
                    );
                  })}
                </div>
                <div
                  id={`${tabsId}-panel-installed`}
                  role="tabpanel"
                  aria-labelledby={`${tabsId}-tab-installed`}
                  hidden={activeTab !== "installed"}
                >
                  {installedTabContent}
                </div>
                {visitedTabs.has("repos") && (
                  <div
                    id={`${tabsId}-panel-repos`}
                    role="tabpanel"
                    aria-labelledby={`${tabsId}-tab-repos`}
                    hidden={activeTab !== "repos"}
                  >
                    <SkillRepoPanel
                      repos={repos}
                      installedSkills={skills}
                      onChanged={load}
                    />
                  </div>
                )}
                {visitedTabs.has("market") && (
                  <div
                    id={`${tabsId}-panel-market`}
                    role="tabpanel"
                    aria-labelledby={`${tabsId}-tab-market`}
                    hidden={activeTab !== "market"}
                  >
                    <SkillsShPanel
                      installedSkills={skills}
                      onChanged={load}
                    />
                  </div>
                )}
              </div>
            ),
          },
        ]}
      />

      <SkillAddModal
        open={addOpen}
        tools={allTools}
        busy={saving}
        onClose={() => setAddOpen(false)}
        onCreateLocal={handleCreateLocal}
        onImportPath={handleImportPath}
        onImportZip={handleImportZip}
      />
      <SkillImportModal
        open={importOpen}
        items={discoverItems}
        tools={allTools}
        busy={importing}
        onClose={() => setImportOpen(false)}
        onImport={handleImport}
      />
      <ConfirmDialog
        open={deleting !== null}
        destructive
        title={t("卸载 Skill")}
        confirmLabel={t("确认卸载")}
        onCancel={() => setDeleting(null)}
        onConfirm={() => void confirmDelete()}
      >
        <p>{t("将卸载「{name}」，清理所有已同步工具的链接并删除统一目录中的副本。", { name: deleting?.name ?? "" })}</p>
      </ConfirmDialog>
    </>
  );
}
