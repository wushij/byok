import { autoUpdate, computePosition, flip, offset, shift } from "@floating-ui/dom";
import { AlertTriangle, Check, Loader2 } from "lucide-react";
import { type ReactNode, useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import type { ToolTargetStatus } from "../../shared/api";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import styles from "./ToolMatrix.module.scss";

export interface MatrixRow {
  id: string;
  title: string;
  subtitle: string;
  subtitleMono?: boolean;
  /** 可选：显示行首状态圆点（如 MCP 至少在一个工具上启用时为绿）。 */
  activeDot?: boolean;
  /** 可选：更细粒度的状态圆点语义（优先级高于 activeDot）。 */
  dotTone?: "idle" | "ok" | "warn" | "bad" | "checking";
  dotTooltip?: string;
  tags?: Array<{
    label: string;
    tone?: "default" | "accent" | "warn" | "ok" | "bad";
    tooltip?: string;
    mono?: boolean;
  }>;
  enabledApps: string[];
  /** 可选：判定某工具是否正通过 `~/.agents/skills` 共享加载此条目（未单独同步时展示虚线指示点）。 */
  isCellShared?: (tool: ToolTargetStatus) => string | null;
  /** 可选：对单个单元格禁用（如 Pi 不支持 SSE MCP）。 */
  isCellDisabled?: (tool: ToolTargetStatus) => string | null;
  actions: ReactNode;
}

/**
 * MCP 与 Skills 共用的跨工具矩阵勾选表。
 * 视觉体系完全沿用 BYOK 现有 Token（--oa-accent、--oa-surface-raised、--oa-border），
 * 支持列悬停高亮、单元格独立加载/失败重试与列头批量操作弹层。
 */
export function ToolMatrix({
  nameHeader,
  rows,
  tools,
  pendingKeys,
  errorKeys,
  onToggle,
  onBulkToggle,
}: {
  nameHeader: string;
  rows: MatrixRow[];
  tools: ToolTargetStatus[];
  pendingKeys: Set<string>;
  errorKeys: Map<string, string>;
  onToggle: (rowId: string, toolId: string, nextEnabled: boolean) => void;
  onBulkToggle: (toolId: string, rowIds: string[], nextEnabled: boolean) => void;
}) {
  const [hoverToolId, setHoverToolId] = useState<string | null>(null);
  const [bulkTool, setBulkTool] = useState<ToolTargetStatus | null>(null);
  const triggerRefs = useRef<Map<string, HTMLButtonElement | null>>(new Map());
  const popRef = useRef<HTMLDivElement>(null);
  const [popPos, setPopPos] = useState({ left: 0, top: 0 });

  useLayoutEffect(() => {
    if (!bulkTool || !popRef.current) return;
    const anchor = triggerRefs.current.get(bulkTool.id);
    if (!anchor) return;
    return autoUpdate(anchor, popRef.current, () => {
      if (!popRef.current) return;
      void computePosition(anchor, popRef.current, {
        placement: "bottom",
        middleware: [offset(6), flip({ padding: 8 }), shift({ padding: 8 })],
      }).then(({ x, y }) => setPopPos({ left: x, top: y }));
    });
  }, [bulkTool]);

  useEffect(() => {
    if (!bulkTool) return;
    const onPointerDown = (event: PointerEvent) => {
      const anchor = triggerRefs.current.get(bulkTool.id);
      if (anchor?.contains(event.target as Node) || popRef.current?.contains(event.target as Node)) {
        return;
      }
      setBulkTool(null);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setBulkTool(null);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [bulkTool]);

  const countsByTool = new Map<string, number>();
  for (const tool of tools) {
    let count = 0;
    for (const row of rows) {
      if (row.enabledApps.includes(tool.id)) count += 1;
    }
    countsByTool.set(tool.id, count);
  }

  return (
    <div className={styles.scrollWrap}>
      <table className={styles.table}>
        <thead>
          <tr>
            <th className={styles.headName}>{nameHeader}</th>
            {tools.map((tool) => {
              const count = countsByTool.get(tool.id) ?? 0;
              const active = hoverToolId === tool.id || bulkTool?.id === tool.id;
              const tooltip = tool.detected
                ? `${tool.label} · ${t("已启用 {count}", { count })}`
                : `${tool.label} · ${t("未检测到本地目录")}`;
              return (
                <th
                  key={tool.id}
                  className={styles.headTool}
                  data-active={active || undefined}
                  data-undetected={!tool.detected || undefined}
                  onMouseEnter={() => setHoverToolId(tool.id)}
                  onMouseLeave={() => setHoverToolId((prev) => (prev === tool.id ? null : prev))}
                >
                  <TooltipTrigger label={tooltip}>
                    <button
                      ref={(el) => {
                        triggerRefs.current.set(tool.id, el);
                      }}
                      type="button"
                      className={styles.toolHeaderBtn}
                      aria-label={tooltip}
                      onClick={() => setBulkTool((cur) => (cur?.id === tool.id ? null : tool))}
                    >
                      <SourceIcon sourceId={tool.id} size="1.15em" />
                      <span className={styles.toolCount} data-nonzero={count > 0 || undefined}>
                        {count}
                      </span>
                    </button>
                  </TooltipTrigger>
                </th>
              );
            })}
            <th className={styles.headActions}>{t("操作")}</th>
          </tr>
        </thead>
        <tbody>
          {rows.map((row) => (
            <tr key={row.id} className={styles.row}>
              <td className={styles.cellName}>
                <div className={styles.nameStack}>
                  <div className={styles.nameLine}>
                    {(row.dotTone !== undefined || row.activeDot !== undefined) && (() => {
                      const dotNode = (
                        <span
                          className={styles.statusDot}
                          data-active={row.dotTone === undefined ? (row.activeDot || undefined) : undefined}
                          data-tone={row.dotTone}
                          tabIndex={row.dotTooltip ? 0 : undefined}
                          role={row.dotTooltip ? "img" : undefined}
                          aria-label={row.dotTooltip}
                        />
                      );
                      return row.dotTooltip
                        ? <TooltipTrigger label={row.dotTooltip}>{dotNode}</TooltipTrigger>
                        : dotNode;
                    })()}
                    <span className={styles.rowTitle} title={row.title}>
                      {row.title}
                    </span>
                    {row.tags?.map((tag) => {
                      const tagNode = (
                        <span
                          key={tag.tooltip ? undefined : tag.label}
                          className={styles.metaTag}
                          data-tone={tag.tone ?? "default"}
                          data-mono={tag.mono || undefined}
                          tabIndex={tag.tooltip ? 0 : undefined}
                          role={tag.tooltip ? "note" : undefined}
                        >
                          {tag.label}
                        </span>
                      );
                      return tag.tooltip
                        ? <TooltipTrigger key={tag.label} label={tag.tooltip}>{tagNode}</TooltipTrigger>
                        : tagNode;
                    })}
                  </div>
                  <span
                    className={styles.rowSub}
                    data-mono={row.subtitleMono || undefined}
                    title={row.subtitle}
                  >
                    {row.subtitle || "—"}
                  </span>
                </div>
              </td>
              {tools.map((tool) => {
                const key = `${row.id}::${tool.id}`;
                const checked = row.enabledApps.includes(tool.id);
                const pending = pendingKeys.has(key);
                const err = errorKeys.get(key);
                const disabledReason = row.isCellDisabled?.(tool) ?? null;
                const sharedReason = !checked ? (row.isCellShared?.(tool) ?? null) : null;
                const active = hoverToolId === tool.id || bulkTool?.id === tool.id;
                const aria = err
                  ? `${row.title} · ${tool.label}: ${err}`
                  : disabledReason
                    ? `${row.title} · ${tool.label}: ${disabledReason}`
                    : sharedReason
                      ? `${row.title} · ${tool.label}: ${sharedReason}`
                      : `${row.title} · ${tool.label} (${checked ? t("已启用") : t("未启用")})`;
                return (
                  <td
                    key={tool.id}
                    className={styles.cellCheck}
                    data-active={active || undefined}
                    onMouseEnter={() => setHoverToolId(tool.id)}
                    onMouseLeave={() => setHoverToolId((prev) => (prev === tool.id ? null : prev))}
                  >
                    <TooltipTrigger label={err ?? disabledReason ?? sharedReason ?? `${tool.label} · ${checked ? t("点击取消同步") : t("点击同步启用")}`}>
                      <button
                        type="button"
                        role="checkbox"
                        aria-checked={checked}
                        aria-label={aria}
                        disabled={pending || Boolean(disabledReason)}
                        className={styles.checkBtn}
                        onClick={() => onToggle(row.id, tool.id, !checked)}
                      >
                        <span
                          className={styles.checkBox}
                          data-checked={checked && !err ? true : undefined}
                          data-shared={sharedReason && !err ? true : undefined}
                          data-error={err ? true : undefined}
                        >
                          {pending ? (
                            <Loader2 size={12} strokeWidth={2.2} className={styles.spin} />
                          ) : err ? (
                            <AlertTriangle size={12} strokeWidth={2.2} />
                          ) : checked ? (
                            <Check size={12} strokeWidth={2.8} />
                          ) : sharedReason ? (
                            <span className={styles.sharedDot} aria-hidden="true" />
                          ) : null}
                        </span>
                      </button>
                    </TooltipTrigger>
                  </td>
                );
              })}
              <td className={styles.cellActions}>
                <div className={styles.actionGroup}>{row.actions}</div>
              </td>
            </tr>
          ))}
        </tbody>
      </table>
      {bulkTool && createPortal(
        <div
          ref={popRef}
          className={styles.bulkPopover}
          style={{ position: "fixed", left: popPos.left, top: popPos.top }}
          role="dialog"
          aria-label={bulkTool.label}
        >
          <div className={styles.bulkHeader}>
            <strong>{bulkTool.label}</strong>
            <small>{t("批量作用于当前显示的 {count} 项", { count: rows.length })}</small>
          </div>
          <button
            type="button"
            className={styles.bulkItem}
            disabled={rows.length === 0}
            onClick={() => {
              const targetIds = rows
                .filter((r) => !r.enabledApps.includes(bulkTool.id) && !r.isCellDisabled?.(bulkTool))
                .map((r) => r.id);
              setBulkTool(null);
              if (targetIds.length > 0) onBulkToggle(bulkTool.id, targetIds, true);
            }}
          >
            <span>{t("全部启用")}</span>
          </button>
          <button
            type="button"
            className={styles.bulkItem}
            disabled={rows.length === 0}
            onClick={() => {
              const targetIds = rows
                .filter((r) => r.enabledApps.includes(bulkTool.id))
                .map((r) => r.id);
              setBulkTool(null);
              if (targetIds.length > 0) onBulkToggle(bulkTool.id, targetIds, false);
            }}
          >
            <span>{t("全部停用")}</span>
          </button>
        </div>,
        document.body,
      )}
    </div>
  );
}
