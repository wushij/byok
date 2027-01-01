import { useMemo, useState } from "react";
import type { ExternalPricingCandidate, ExternalPricingPreview } from "../../../shared/api";
import { Button } from "../../../shared/ui/Button";
import { Icon } from "../../../shared/ui/Icon";
import { Modal } from "../../../shared/ui/Modal";
import { SearchInput } from "../../../shared/ui/SearchInput";
import { resolveModelVendorIcon } from "../../../shared/utils/modelFamilyIcon";
import { formatPrice, USD_TO_CNY_RATE, type Currency } from "../../home/metrics/tokenCost";
import styles from "./ExternalPricingSyncModal.module.scss";

export function ExternalPricingSyncModal({
  preview,
  currency,
  busy,
  onClose,
  onApply,
}: {
  preview: ExternalPricingPreview;
  currency: Currency;
  busy: boolean;
  onClose: () => void;
  onApply: (items: ExternalPricingCandidate[]) => void;
}) {
  const [query, setQuery] = useState("");
  const [tab, setTab] = useState<"all" | "new" | "update">("all");
  const [selected, setSelected] = useState<Set<string>>(() => {
    const init = new Set<string>();
    for (const item of preview.items) {
      if (item.status === "update") init.add(item.model_id);
    }
    return init;
  });

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    return preview.items.filter(item => {
      if (tab !== "all" && item.status !== tab) return false;
      if (!q) return true;
      return item.model_id.toLowerCase().includes(q)
        || item.display_name.toLowerCase().includes(q)
        || item.vendor.toLowerCase().includes(q);
    });
  }, [preview.items, query, tab]);

  const newCount = useMemo(() => preview.items.filter(i => i.status === "new").length, [preview.items]);
  const updateCount = preview.items.length - newCount;

  const toggle = (id: string) => {
    setSelected(prev => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const selectFiltered = () => {
    setSelected(prev => {
      const next = new Set(prev);
      // 与界面展示一致，仅勾选当前可见的前 200 项，避免误导入未审阅模型。
      for (const item of filtered.slice(0, 200)) next.add(item.model_id);
      return next;
    });
  };

  const clearSelection = () => setSelected(new Set());

  const rateText = (usd: number) =>
    currency === "CNY" ? `¥${formatPrice(usd * USD_TO_CNY_RATE)}` : `$${formatPrice(usd)}`;

  const chosenItems = useMemo(
    () => preview.items.filter(item => selected.has(item.model_id)),
    [preview.items, selected],
  );

  return (
    <Modal
      open
      wide
      busy={busy}
      title={t("同步参考定价（models.dev）")}
      closeLabel={t("取消")}
      submitLabel={t("导入所选（{count}）", { count: chosenItems.length })}
      submitDisabled={busy || chosenItems.length === 0}
      onClose={() => { if (!busy) onClose(); }}
      onSubmit={() => onApply(chosenItems)}
    >
      <div className={styles.body}>
        <div className={styles.summary}>
          <span>{t("来源：{url}", { url: preview.source_url })}</span>
          <span>
            {t("新增 {added} · 更新 {updated} · 手动锁定跳过 {locked} · 峰谷保护跳过 {peak}", {
              added: newCount,
              updated: updateCount,
              locked: preview.skipped_locked,
              peak: preview.skipped_peak_off_peak,
            })}
          </span>
        </div>
        <div className={styles.note}>
          {t("仅写入 USD 基准单价，不会覆盖你手动锁定的规则；人民币展示按 1 USD = {rate} CNY 自动折算。", { rate: USD_TO_CNY_RATE })}
        </div>

        <div className={styles.toolbar}>
          <SearchInput
            className={styles.search}
            value={query}
            onValueChange={setQuery}
            ariaLabel={t("搜索同步模型")}
            placeholder={t("搜模型名或厂商…")}
          />
          <div className={styles.tabs}>
            <button type="button" aria-pressed={tab === "all"} onClick={() => setTab("all")}>
              {t("全部 {count}", { count: preview.items.length })}
            </button>
            <button type="button" aria-pressed={tab === "new"} onClick={() => setTab("new")}>
              {t("新增 {count}", { count: newCount })}
            </button>
            <button type="button" aria-pressed={tab === "update"} onClick={() => setTab("update")}>
              {t("更新 {count}", { count: updateCount })}
            </button>
          </div>
          <div className={styles.quick}>
            <Button size="small" onClick={selectFiltered}>{t("全选当前")}</Button>
            <Button size="small" onClick={clearSelection}>{t("清空")}</Button>
          </div>
        </div>

        <div className={styles.list}>
          {filtered.length === 0 ? (
            <div className={styles.empty}>{t("没有可导入的差异项")}</div>
          ) : (
            filtered.slice(0, 200).map(item => {
              const checked = selected.has(item.model_id);
              const vendorIcon = resolveModelVendorIcon({ model_id: item.model_id });
              return (
                <label key={item.model_id} className={styles.row} data-checked={checked || undefined}>
                  <input type="checkbox" checked={checked} onChange={() => toggle(item.model_id)} />
                  <div className={styles.meta}>
                    <span className={styles.modelLine}>
                      <span className={styles.modelIcon} data-tile={vendorIcon.tile || undefined} aria-hidden="true">
                        <Icon icon={vendorIcon.icon} src={vendorIcon.src} size={vendorIcon.tile ? "100%" : "1em"} />
                      </span>
                      <span className={styles.modelId}>{item.model_id}</span>
                    </span>
                    <span className={styles.vendor}>{item.vendor}</span>
                  </div>
                  <span className={styles.badge} data-kind={item.status}>
                    {item.status === "new" ? t("新增") : t("更新")}
                  </span>
                  <div className={styles.rates}>
                    <span>{t("入")} {rateText(item.input_per_million)}</span>
                    <span>{t("出")} {rateText(item.output_per_million)}</span>
                    <span>{t("读")} {rateText(item.cache_read_per_million)}</span>
                    <span>{t("写")} {rateText(item.cache_write_per_million)}</span>
                  </div>
                </label>
              );
            })
          )}
          {filtered.length > 200 && (
            <div className={styles.more}>{t("仅显示前 200 项，请输入关键词缩小范围")}</div>
          )}
        </div>
      </div>
    </Modal>
  );
}
