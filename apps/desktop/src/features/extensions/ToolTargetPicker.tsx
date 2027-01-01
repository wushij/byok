import { useMemo, useState } from "react";
import type { ToolTargetStatus } from "../../shared/api";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import styles from "./ToolTargetPicker.module.scss";

export interface ToolChipBadge {
  label: string;
  tone?: "default" | "warn" | "accent";
  title?: string;
}

/**
 * MCP 与 Skills 弹窗共用的工具同步选择器：
 * - 统一 34px 单行卡片，长名称自动省略号，绝不折行成参差药丸；
 * - 默认优先显示本机已检测工具，并支持一键展开未检测工具、全选与清空；
 * - 支持禁选原因（如 Pi / Antigravity / Oh My Pi 不支持 SSE）与提示微角标（如 Codex 按 HTTP 写入、共享 ~/.agents/skills）。
 */
export function ToolTargetPicker({
  label,
  tools,
  selected,
  onChange,
  disabledReason,
  badgeFor,
  note,
}: {
  label: string;
  tools: ToolTargetStatus[];
  selected: string[];
  onChange: (next: string[]) => void;
  disabledReason?: (tool: ToolTargetStatus) => string | null;
  badgeFor?: (tool: ToolTargetStatus) => ToolChipBadge | null;
  note?: string;
}) {
  const [showUndetected, setShowUndetected] = useState(false);

  const detected = useMemo(() => tools.filter((tool) => tool.detected), [tools]);
  const undetected = useMemo(() => tools.filter((tool) => !tool.detected), [tools]);
  // 若有已被勾选但未检测到的工具，自动并入显示以免用户看不到已选状态。
  const visibleTools = useMemo(() => {
    if (detected.length === 0 || showUndetected) return tools;
    return tools.filter((tool) => tool.detected || selected.includes(tool.id));
  }, [detected.length, selected, showUndetected, tools]);

  const hiddenCount = tools.length - visibleTools.length;

  const toggle = (toolId: string) => {
    onChange(
      selected.includes(toolId)
        ? selected.filter((id) => id !== toolId)
        : [...selected, toolId],
    );
  };

  const selectAllVisible = () => {
    const allowed = visibleTools
      .filter((tool) => !disabledReason?.(tool))
      .map((tool) => tool.id);
    onChange([...new Set([...selected, ...allowed])]);
  };

  const clearAll = () => {
    onChange([]);
  };

  return (
    <div className={styles.wrap}>
      <div className={styles.header}>
        <span className={styles.label}>
          {label}
          {selected.length > 0 ? ` (${selected.length})` : ""}
        </span>
        <div className={styles.headerActions}>
          <button type="button" className={styles.linkBtn} onClick={selectAllVisible}>
            {t("全选")}
          </button>
          <button
            type="button"
            className={styles.linkBtn}
            disabled={selected.length === 0}
            onClick={clearAll}
          >
            {t("清空")}
          </button>
          {(hiddenCount > 0 || (showUndetected && undetected.length > 0)) && (
            <button
              type="button"
              className={styles.linkBtn}
              onClick={() => setShowUndetected((prev) => !prev)}
            >
              {showUndetected
                ? t("隐藏未检测")
                : t("显示未检测 ({count})", { count: hiddenCount })}
            </button>
          )}
        </div>
      </div>

      <div className={styles.grid}>
        {visibleTools.map((tool) => {
          const checked = selected.includes(tool.id);
          const reason = disabledReason?.(tool) ?? null;
          const badge = reason ? null : (badgeFor?.(tool) ?? null);
          const title = reason ?? badge?.title ?? tool.mcp_path ?? tool.skills_dir ?? tool.label;
          return (
            <label
              key={tool.id}
              className={styles.chip}
              data-checked={checked || undefined}
              data-disabled={reason ? true : undefined}
              data-undetected={!tool.detected && !checked ? true : undefined}
              title={title}
            >
              <input
                type="checkbox"
                checked={checked}
                disabled={Boolean(reason)}
                onChange={() => toggle(tool.id)}
              />
              <SourceIcon sourceId={tool.id} size="1em" />
              <span className={styles.name}>{tool.label}</span>
              {badge && (
                <span className={styles.badge} data-tone={badge.tone ?? "default"} title={badge.title}>
                  {badge.label}
                </span>
              )}
            </label>
          );
        })}
      </div>

      {note && <span className={styles.note}>{note}</span>}
    </div>
  );
}
