import { autoUpdate, computePosition, flip, offset, shift } from "@floating-ui/dom";
import { useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { ScrollArea } from "../../shared/scrollable/ScrollArea";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import { SearchInput } from "../../shared/ui/SearchInput";
import { modelDisplayName } from "./modelBulkAdd";
import styles from "./ModelDiscoveryPicker.module.scss";

/**
 * 「获取模型」发现多个候选时的选择浮层。
 *
 * 贴着模型名称字段展开，而不是塞在弹窗底部：用户点完按钮视线就在字段上，结果出现在
 * 别处会以为卡住了。列表用自己的滚动容器，滚轮不会被弹窗的滚动区抢走。
 */
export function ModelDiscoveryPicker({ anchor, models, existing, busy, onClose, onConfirm }: {
  anchor: HTMLElement | null;
  models: string[];
  existing: Set<string>;
  busy: boolean;
  onClose: () => void;
  onConfirm: (modelIds: string[]) => void;
}) {
  const popover = useRef<HTMLDivElement>(null);
  const [query, setQuery] = useState("");
  const [selected, setSelected] = useState<Set<string>>(() => new Set());

  useEffect(() => {
    setQuery("");
    setSelected(new Set());
  }, [models]);

  useEffect(() => {
    const node = popover.current;
    if (!anchor || !node) return;
    return autoUpdate(anchor, node, () => void computePosition(anchor, node, {
      /* 浮层用 position: fixed，坐标也必须按 fixed 策略算，否则会被当成文档坐标而偏移。 */
      strategy: "fixed",
      placement: "bottom-start",
      middleware: [offset(6), flip({ padding: 12 }), shift({ padding: 12 })],
    }).then(({ x, y }) => {
      node.style.left = `${x}px`;
      node.style.top = `${y}px`;
    }));
  }, [anchor]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    const onPointer = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!popover.current?.contains(target) && !anchor?.contains(target)) onClose();
    };
    document.addEventListener("keydown", onKey);
    document.addEventListener("pointerdown", onPointer);
    return () => {
      document.removeEventListener("keydown", onKey);
      document.removeEventListener("pointerdown", onPointer);
    };
  }, [anchor, onClose]);

  const visible = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return needle ? models.filter((modelId) => modelId.toLowerCase().includes(needle)) : models;
  }, [models, query]);
  const selectedIds = [...selected];
  const submitLabel = selectedIds.length === 1
    ? t("选择这个模型")
    : t("添加 {count} 个模型", { count: selectedIds.length });

  if (!anchor) return null;

  return createPortal(<div ref={popover} className={styles.popover} role="dialog" aria-label={t("选择模型")}>
    <div className={styles.header}>
      <strong>{t("选择模型")}</strong>
    </div>
    <SearchInput
      className={styles.search}
      value={query}
      onValueChange={setQuery}
      ariaLabel={t("搜索模型")}
      placeholder={t("搜索模型")}
    />
    <ScrollArea className={styles.list} contentClassName={styles.listContent}>
      {visible.map((modelId) => {
        const configured = existing.has(modelId);
        return <div className={styles.row} key={modelId} title={modelId}>
          <Checkbox
            checked={selected.has(modelId)}
            disabled={configured || busy}
            label={modelDisplayName(modelId)}
            onChange={(checked) => setSelected((current) => {
              const next = new Set(current);
              if (checked) next.add(modelId);
              else next.delete(modelId);
              return next;
            })}
          />
          {configured && <span className={styles.existing}>{t("已存在")}</span>}
        </div>;
      })}
      {visible.length === 0 && <p className={styles.empty}>{t("没有匹配的模型")}</p>}
    </ScrollArea>
    <div className={styles.footer}>
      <Button variant="primary" size="small" disabled={busy || selectedIds.length === 0} onClick={() => onConfirm(selectedIds)}>
        {busy ? t("处理中…") : submitLabel}
      </Button>
    </div>
  </div>, document.body);
}
