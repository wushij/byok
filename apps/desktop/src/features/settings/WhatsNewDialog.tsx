import { useEffect, useState } from "react";
import { ChevronDown, ChevronRight, ExternalLink } from "lucide-react";
import { useI18n } from "../../i18n/store";
import { api } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Modal } from "../../shared/ui/Modal";
import {
  releaseTagUrl,
  resolveWhatsNewText,
  whatsNewTypeLabel,
  type WhatsNewEntry,
} from "./whatsNew";
import styles from "./WhatsNewDialog.module.scss";

/** 默认展开的版本数，避免版本积累过多时弹窗信息过密。 */
const EXPANDED_VERSIONS = 3;

interface WhatsNewDialogProps {
  open: boolean;
  onClose: () => void;
  entries: WhatsNewEntry[];
  currentVersion: string | null;
}

/**
 * 「近期更新」弹窗：数据随应用打包内置，离线秒开。
 * 复用全局 Modal 滚动容器，不额外嵌套滚动条。
 */
export function WhatsNewDialog({ open, onClose, entries, currentVersion }: WhatsNewDialogProps) {
  const { locale } = useI18n();
  const [showAll, setShowAll] = useState(false);

  useEffect(() => {
    if (!open) setShowAll(false);
  }, [open]);

  const visible = showAll ? entries : entries.slice(0, EXPANDED_VERSIONS);
  const hiddenCount = entries.length - visible.length;

  const openRelease = (version?: string) => {
    void api.openExternalUrl(releaseTagUrl(version)).catch(() => {});
  };

  return (
    <Modal
      open={open}
      title={t("近期更新")}
      dialogClassName={styles.dialog}
      hideClose
      initialFocus="submit"
      onClose={onClose}
      onSubmit={onClose}
      submitLabel={t("知道了")}
      secondaryAction={(
        <Button className={styles.footerLink} onClick={() => openRelease()}>
          <span>{t("查看完整日志")}</span>
          <ExternalLink size={13} strokeWidth={1.8} aria-hidden="true" />
        </Button>
      )}
    >
      {visible.length === 0 ? (
        <p className={styles.empty}>{t("暂无更新记录")}</p>
      ) : (
        <div className={styles.list}>
          {visible.map((entry) => {
            const isCurrent = Boolean(
              currentVersion && currentVersion !== "unknown" && entry.version === currentVersion,
            );
            return (
              <section key={entry.version} className={styles.section}>
                <div className={styles.sectionHead}>
                  <div className={styles.versionGroup}>
                    <span className={styles.versionTitle}>v{entry.version}</span>
                    {isCurrent && <span className={styles.metaPill}>{t("当前")}</span>}
                    {entry.status === "draft" && (
                      <span className={styles.metaPill} data-tone="draft">{t("待审核")}</span>
                    )}
                  </div>
                  <button
                    type="button"
                    className={styles.detailLink}
                    onClick={() => openRelease(entry.version)}
                  >
                    <span>{t("详情")}</span>
                    <ExternalLink size={12} strokeWidth={1.8} aria-hidden="true" />
                  </button>
                </div>
                <ul className={styles.items}>
                  {entry.items.map((item, index) => (
                    <li key={`${entry.version}-${index}`} className={styles.item}>
                      <span className={styles.typeTag} data-type={item.type}>
                        {whatsNewTypeLabel(item.type)}
                      </span>
                      <span className={styles.itemText}>{resolveWhatsNewText(item, locale)}</span>
                    </li>
                  ))}
                </ul>
              </section>
            );
          })}
          {hiddenCount > 0 ? (
            <button type="button" className={styles.expandBtn} onClick={() => setShowAll(true)}>
              <ChevronRight size={13} strokeWidth={1.9} aria-hidden="true" />
              <span>{t("展开更早的 {count} 个版本", { count: hiddenCount })}</span>
            </button>
          ) : entries.length > EXPANDED_VERSIONS ? (
            <button type="button" className={styles.expandBtn} onClick={() => setShowAll(false)}>
              <ChevronDown size={13} strokeWidth={1.9} aria-hidden="true" />
              <span>{t("收起更早版本")}</span>
            </button>
          ) : null}
        </div>
      )}
    </Modal>
  );
}
