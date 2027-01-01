import { SourceIcon } from "../../shared/ui/SourceIcon";
import { TooltipTrigger } from "../../shared/ui/TooltipTrigger";
import { formatCompactInteger } from "../../shared/utils/numberFormat";
import type { ExternalSourceStatus } from "../../shared/api";
import styles from "./SourceFilterBar.module.scss";

/** 固定置顶顺序（位于「全部」与 BYOK 图标之后）：反重力、Codex、Claude、ZCode。 */
const PRIORITY_SOURCE_ORDER = ["antigravity", "codex", "claude_code", "zcode"] as const;

function sortActiveSources(sources: ExternalSourceStatus[]): ExternalSourceStatus[] {
  const rank = (id: string) => {
    const index = PRIORITY_SOURCE_ORDER.indexOf(id as (typeof PRIORITY_SOURCE_ORDER)[number]);
    return index === -1 ? PRIORITY_SOURCE_ORDER.length : index;
  };
  return sources
    .map((src, index) => ({ src, index, priority: rank(src.id) }))
    .sort((left, right) => left.priority - right.priority || left.index - right.index)
    .map(item => item.src);
}

export function SourceFilterBar({
  sources,
  selected,
  onSelect,
}: {
  sources: ExternalSourceStatus[];
  selected: string | null;
  onSelect: (source: string | null) => void;
}) {
  const activeSources = sortActiveSources(
    sources.filter(s => s.calls > 0 || (s.enabled && s.implemented && s.detected)),
  );
  if (activeSources.length === 0) return null;

  return (
    <div className={styles.bar} role="group" aria-label={t("按工具来源筛选")}>
      <button
        type="button"
        className={styles.pill}
        aria-pressed={selected === null}
        onClick={() => onSelect(null)}
      >
        {t("全部")}
      </button>
      <TooltipTrigger label={t("BYOK 实时转发流量")}>
        <button
          type="button"
          className={styles.iconPill}
          aria-label={t("BYOK 实时转发流量")}
          aria-pressed={selected === "byok"}
          onClick={() => onSelect(selected === "byok" ? null : "byok")}
        >
          <SourceIcon sourceId="byok" size="1.15em" className={styles.glyph} />
        </button>
      </TooltipTrigger>
      {activeSources.map(src => {
        const label = src.calls > 0 ? `${src.label} · ${formatCompactInteger(src.calls)}` : src.label;
        return (
          <TooltipTrigger key={src.id} label={label}>
            <button
              type="button"
              className={styles.iconPill}
              aria-label={label}
              aria-pressed={selected === src.id}
              onClick={() => onSelect(selected === src.id ? null : src.id)}
            >
              <SourceIcon sourceId={src.id} size="1.15em" className={styles.glyph} />
            </button>
          </TooltipTrigger>
        );
      })}
    </div>
  );
}
