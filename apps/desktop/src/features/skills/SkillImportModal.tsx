import { AlertTriangle, Check, Folder, Layers } from "lucide-react";
import { useEffect, useMemo, useState } from "react";
import type { DiscoveredSkillItem, SkillImportConflictPolicy, ToolTargetStatus } from "../../shared/api";
import { Checkbox } from "../../shared/ui/Checkbox";
import controls from "../../shared/ui/Controls.module.scss";
import { Modal } from "../../shared/ui/Modal";
import { SearchInput } from "../../shared/ui/SearchInput";
import { Segmented } from "../../shared/ui/Segmented";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import styles from "./SkillsManagementPage.module.scss";

export function SkillImportModal({
  open,
  items,
  tools,
  busy,
  onClose,
  onImport,
}: {
  open: boolean;
  items: DiscoveredSkillItem[];
  tools: ToolTargetStatus[];
  busy: boolean;
  onClose: () => void;
  onImport: (
    directories: string[],
    options: { conflict_policy: SkillImportConflictPolicy; include_shared_sources: boolean },
  ) => Promise<void>;
}) {
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const [conflictPolicy, setConflictPolicy] = useState<SkillImportConflictPolicy>("preserve");
  const [includeSharedSources, setIncludeSharedSources] = useState(false);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setSelected(items.filter((item) => !item.already_managed && !item.ignored).map((item) => item.directory));
    setConflictPolicy("preserve");
    setIncludeSharedSources(false);
  }, [items, open]);

  const toggle = (dir: string) => {
    setSelected((prev) => (prev.includes(dir) ? prev.filter((item) => item !== dir) : [...prev, dir]));
  };

  const labelById = useMemo(() => new Map(tools.map((tool) => [tool.id, tool.label])), [tools]);
  const normalizedQuery = query.trim().toLowerCase();

  const visibleItems = useMemo(() => {
    if (!normalizedQuery) return items;
    return items.filter((item) => {
      const names = [
        item.name,
        item.directory,
        item.description ?? "",
        ...item.sources.map((id) => labelById.get(id) ?? id),
        ...(item.shared_sources ?? []).map((id) => labelById.get(id) ?? id),
      ];
      return names.some((field) => field.toLowerCase().includes(normalizedQuery));
    });
  }, [items, labelById, normalizedQuery]);

  // 仅依据当前已勾选项决定是否展示冲突策略与共享同步选项，避免取消冲突项后仍干扰决策。
  const selectedSet = useMemo(() => new Set(selected), [selected]);
  const selectedItems = useMemo(
    () => items.filter((item) => selectedSet.has(item.directory)),
    [items, selectedSet],
  );
  const hasSelectedConflict = selectedItems.some((item) => (item.conflicts?.length ?? 0) > 0);
  const affectedSharedIds = useMemo(() => {
    const ids = new Set<string>();
    for (const item of selectedItems) {
      for (const id of item.shared_sources ?? []) ids.add(id);
    }
    return [...ids];
  }, [selectedItems]);
  const allVisibleSelected = visibleItems.length > 0
    && visibleItems.every((item) => selectedSet.has(item.directory));

  const toggleAllVisible = () => {
    if (allVisibleSelected) {
      const visibleDirs = new Set(visibleItems.map((item) => item.directory));
      setSelected((prev) => prev.filter((dir) => !visibleDirs.has(dir)));
      return;
    }
    const merged = new Set(selected);
    for (const item of visibleItems) merged.add(item.directory);
    setSelected([...merged]);
  };

  return (
    <Modal
      open={open}
      dialogClassName={styles.importDialog}
      busy={busy}
      title={t("导入本机发现的 Skill")}
      submitLabel={t("导入已选 ({count})", { count: selected.length })}
      submitDisabled={selected.length === 0}
      onClose={onClose}
      onSubmit={() =>
        void onImport(selected, {
          conflict_policy: conflictPolicy,
          include_shared_sources: includeSharedSources,
        })
      }
    >
      <div className={styles.importShell}>
        <p className={styles.importLead}>
          {t("复制到统一目录 ~/.byok/skills，自动忽略 *.bak* 备份文件并保留各工具既有启用状态。")}
        </p>

        <div className={styles.importToolbar}>
          <SearchInput
            className={styles.importSearch}
            value={query}
            onValueChange={setQuery}
            ariaLabel={t("搜索待导入 Skill")}
            placeholder={t("搜索名称、目录或工具…")}
          />
          <button
            type="button"
            className={`${controls.secondary} ${controls.small}`}
            disabled={visibleItems.length === 0}
            onClick={toggleAllVisible}
          >
            {allVisibleSelected ? t("取消全选") : t("全选")}
          </button>
        </div>

        <div className={styles.importList}>
          {visibleItems.map((item) => {
            const checked = selectedSet.has(item.directory);
            const sharedIds = item.shared_sources ?? [];
            const conflicts = item.conflicts ?? [];
            const showDir = item.directory.toLowerCase() !== item.name.toLowerCase();
            return (
              <div
                key={item.directory}
                className={styles.importRow}
                data-selected={checked || undefined}
                onClick={() => toggle(item.directory)}
                role="checkbox"
                aria-checked={checked}
                tabIndex={0}
                onKeyDown={(event) => {
                  if (event.key === " " || event.key === "Enter") {
                    event.preventDefault();
                    toggle(item.directory);
                  }
                }}
              >
                <span className={styles.importCheck} data-checked={checked || undefined} aria-hidden="true">
                  {checked && <Check size={12} strokeWidth={2.8} />}
                </span>

                <div className={styles.importMeta}>
                  <div className={styles.importTitleLine}>
                    <strong>{item.name}</strong>
                    {showDir && <span className={styles.dirChip}>{item.directory}</span>}
                    {conflicts.length > 0 && (
                      <span className={styles.conflictBadge}>
                        <AlertTriangle size={11} strokeWidth={2.2} aria-hidden="true" />
                        {t("{count} 处差异", { count: conflicts.length })}
                      </span>
                    )}
                  </div>

                  <span className={styles.importSub} title={item.description ?? item.sample_path}>
                    {item.description || item.sample_path}
                  </span>

                  {(sharedIds.length > 0 || (item.has_shared_copy && item.sources.length === 0)) && (
                    <div className={styles.importSharedRow}>
                      <Layers size={12} strokeWidth={2} aria-hidden="true" />
                      <span className={styles.importSharedLabel}>
                        {sharedIds.length > 0
                          ? t("通过 ~/.agents/skills 共享生效：")
                          : t("仅位于 ~/.agents/skills")}
                      </span>
                      {sharedIds.length > 0 && (
                        <div className={styles.inlineToolChips}>
                          {sharedIds.map((id) => (
                            <span key={id} className={styles.toolMiniChip}>
                              <SourceIcon sourceId={id} size="0.95em" />
                              <span>{labelById.get(id) ?? id}</span>
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                  )}

                  {conflicts.length > 0 && (
                    <div className={styles.importConflictBox}>
                      {item.baseline_label && (
                        <span className={styles.baselineTag}>
                          {t("基准：{source}", { source: item.baseline_label })}
                        </span>
                      )}
                      <span className={styles.importConflictText}>
                        {conflicts
                          .map((c) => `${c.app_label}（${c.files.join("、")}）`)
                          .join("；")}
                      </span>
                    </div>
                  )}
                </div>

                <div className={styles.sourceIcons} title={item.sources.map((id) => labelById.get(id) ?? id).join("、") || "~/.agents/skills"}>
                  {item.sources.length > 0 ? (
                    item.sources.map((sourceId) => (
                      <span key={sourceId} className={styles.sourceDotChip} title={labelById.get(sourceId) ?? sourceId}>
                        <SourceIcon sourceId={sourceId} size="1em" />
                      </span>
                    ))
                  ) : (
                    <span className={styles.sharedOriginChip}>
                      <Folder size={12} strokeWidth={2} aria-hidden="true" />
                      <span>~/.agents</span>
                    </span>
                  )}
                </div>
              </div>
            );
          })}
        </div>

        {(hasSelectedConflict || affectedSharedIds.length > 0) && (
          <div className={styles.importOptions}>
            {hasSelectedConflict && (
              <div className={styles.importOptionBlock}>
                <div className={styles.importOptionRow}>
                  <span className={styles.label}>{t("检测到内容差异时的处理策略")}</span>
                  <Segmented
                    ariaLabel={t("冲突处理策略")}
                    value={conflictPolicy}
                    onChange={(next) => setConflictPolicy(next as SkillImportConflictPolicy)}
                    options={[
                      { value: "preserve", label: t("仅纳管保留目标") },
                      { value: "overwrite", label: t("用主副本覆盖") },
                      { value: "skip", label: t("跳过冲突项") },
                    ]}
                  />
                </div>
                {conflictPolicy === "overwrite" && (
                  <div className={styles.inlineWarnAlert} role="note">
                    <AlertTriangle size={14} strokeWidth={2} aria-hidden="true" />
                    <span>{t("覆盖将以上方标注的基准副本替换差异目录，并清理目标目录内旧的 .bak 备份文件；符号链接目标将被自动跳过。")}</span>
                  </div>
                )}
              </div>
            )}

            {affectedSharedIds.length > 0 && (
              <div className={styles.importOptionBlock}>
                <Checkbox
                  checked={includeSharedSources}
                  label={t("同时为通过 ~/.agents/skills 共享生效的工具建立独立同步")}
                  onChange={setIncludeSharedSources}
                />
                {includeSharedSources && (
                  <div className={styles.inlineToolChips}>
                    {affectedSharedIds.map((id) => (
                      <span key={id} className={styles.toolMiniChip}>
                        <SourceIcon sourceId={id} size="0.95em" />
                        <span>{labelById.get(id) ?? id}</span>
                      </span>
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        )}
      </div>
    </Modal>
  );
}
