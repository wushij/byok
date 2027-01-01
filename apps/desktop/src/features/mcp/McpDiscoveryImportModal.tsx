import { AlertTriangle, Check } from "lucide-react";
import { useEffect, useState } from "react";
import type { DiscoveredMcpItem } from "../../shared/api";
import { Modal } from "../../shared/ui/Modal";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import controls from "../../shared/ui/Controls.module.scss";
import styles from "./McpManagementPage.module.scss";

export function McpDiscoveryImportModal({
  open,
  items,
  busy,
  onClose,
  onImport,
}: {
  open: boolean;
  items: DiscoveredMcpItem[];
  busy: boolean;
  onClose: () => void;
  onImport: (ids: string[]) => Promise<void>;
}) {
  const [selected, setSelected] = useState<string[]>([]);

  useEffect(() => {
    if (!open) return;
    setSelected(items.filter((item) => !item.already_managed && !item.ignored).map((item) => item.id));
  }, [items, open]);

  const toggle = (id: string) => {
    setSelected((prev) => (prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id]));
  };

  return (
    <Modal
      open={open}
      wide
      busy={busy}
      title={t("导入本机发现的 MCP")}
      submitLabel={t("导入已选 ({count})", { count: selected.length })}
      submitDisabled={selected.length === 0}
      onClose={onClose}
      onSubmit={() => void onImport(selected)}
    >
      <div className={styles.toolbarRow}>
        <span className={styles.hint}>{t("仅读取各工具的用户级配置，导入后将由 BYOK 统一同步管理。")}</span>
        <button
          type="button"
          className={`${controls.secondary} ${controls.small}`}
          onClick={() =>
            setSelected((prev) =>
              prev.length === items.length ? [] : items.map((item) => item.id),
            )
          }
        >
          {selected.length === items.length ? t("取消全选") : t("全选")}
        </button>
      </div>
      <div className={styles.importList}>
        {items.map((item) => {
          const checked = selected.includes(item.id);
          return (
            <div
              key={item.id}
              className={styles.importRow}
              data-selected={checked || undefined}
              role="checkbox"
              aria-checked={checked}
              tabIndex={0}
              onClick={() => toggle(item.id)}
              onKeyDown={(event) => {
                if (event.key === " " || event.key === "Enter") {
                  event.preventDefault();
                  toggle(item.id);
                }
              }}
            >
              <span className={styles.importCheck} data-checked={checked || undefined} aria-hidden="true">
                {checked && <Check size={12} strokeWidth={2.8} />}
              </span>
              <div className={styles.importMeta}>
                <div className={styles.importTitleLine}>
                  <strong>{item.id}</strong>
                  {item.conflict && (
                    <span className={styles.conflictPill}>
                      <AlertTriangle size={11} strokeWidth={2} />
                      <span>{t("多工具定义存在差异")}</span>
                    </span>
                  )}
                </div>
                <span className={styles.importSummary} title={item.summary}>
                  {item.summary || item.transport_type}
                </span>
              </div>
              <div className={styles.sourceIcons}>
                {item.sources.map((sourceId) => (
                  <SourceIcon key={sourceId} sourceId={sourceId} size="1.05em" />
                ))}
              </div>
            </div>
          );
        })}
      </div>
    </Modal>
  );
}
