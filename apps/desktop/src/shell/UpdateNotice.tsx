import { memo } from "react";
import { ArrowUp, X } from "lucide-react";
import { AnimatePresence, motion, useReducedMotion } from "motion/react";
import { useLocation, useNavigate } from "react-router-dom";
import {
  dismissUpdateNotice,
  useAvailableUpdate,
  useUpdateNoticeDismissed,
} from "../features/settings/startupUpdateCheck";
import styles from "./UpdateNotice.module.scss";

/**
 * 发现新版本时的轻量毛玻璃浮卡提示。
 *
 * 宽屏停靠右下角与底部居中 Dock 齐平错开，中等宽度自动上移至 Dock 上方防碰撞；
 * 用户已在「设置 → 关于与更新」页或手动关闭当前版本浮卡时自动隐藏，Dock 与设置页圆点仍保留。
 */
export const UpdateNotice = memo(function UpdateNotice() {
  const available = useAvailableUpdate();
  const dismissed = useUpdateNoticeDismissed(available?.version);
  const location = useLocation();
  const navigate = useNavigate();
  const reducedMotion = useReducedMotion();

  const onAboutPage = location.pathname === "/settings"
    && new URLSearchParams(location.search).get("section") === "about";
  const visible = Boolean(available && !dismissed && !onAboutPage);

  const openAbout = () => {
    if (!available) return;
    dismissUpdateNotice(available.version);
    void navigate("/settings?section=about");
  };

  const dismiss = () => {
    if (!available) return;
    dismissUpdateNotice(available.version);
  };

  return (
    <div className={styles.anchor} aria-live="polite">
      <AnimatePresence>
        {visible && available && (
          <motion.aside
            key={available.version}
            role="status"
            aria-label={t("发现新版本 {version}", { version: available.version })}
            className={styles.card}
            initial={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 12, scale: 0.96 }}
            animate={reducedMotion ? { opacity: 1 } : { opacity: 1, y: 0, scale: 1 }}
            exit={reducedMotion ? { opacity: 0 } : { opacity: 0, y: 8, scale: 0.96 }}
            transition={reducedMotion ? { duration: 0.12 } : { type: "spring", stiffness: 340, damping: 28, mass: 0.7 }}
          >
            <div className={styles.iconWrap} aria-hidden="true">
              <ArrowUp size={15} strokeWidth={2.2} />
              <span className={styles.pulseDot} />
            </div>
            <div className={styles.body}>
              <div className={styles.titleRow}>
                <strong>{t("发现新版本")}</strong>
                <span className={styles.versionPill}>v{available.version}</span>
              </div>
              <span className={styles.subtitle}>{t("可前往查看更新内容并一键升级")}</span>
            </div>
            <div className={styles.actions}>
              <button type="button" className={styles.actionBtn} onClick={openAbout}>
                {t("去更新")}
              </button>
              <button
                type="button"
                className={styles.closeBtn}
                aria-label={t("关闭更新提示")}
                title={t("稍后再说")}
                onClick={dismiss}
              >
                <X size={14} strokeWidth={2} />
              </button>
            </div>
          </motion.aside>
        )}
      </AnimatePresence>
    </div>
  );
});
