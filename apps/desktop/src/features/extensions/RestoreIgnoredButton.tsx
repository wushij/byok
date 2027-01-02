import { RotateCcw } from "lucide-react";
import styles from "./RestoreIgnoredButton.module.scss";

/**
 * MCP 与 Skills 工具栏共用的「恢复已忽略发现项」轻量胶囊按钮。
 * 仅在 `count > 0` 时渲染，避免误点横幅「忽略」后在界面上无入口找回。
 */
export function RestoreIgnoredButton({
  count,
  busy = false,
  onClick,
}: {
  count: number;
  busy?: boolean;
  onClick: () => void;
}) {
  if (count <= 0) return null;
  return (
    <button
      type="button"
      className={styles.button}
      disabled={busy}
      onClick={onClick}
    >
      <RotateCcw size={12} strokeWidth={2} aria-hidden="true" />
      <span>{t("已忽略 {count} · 恢复", { count })}</span>
    </button>
  );
}
