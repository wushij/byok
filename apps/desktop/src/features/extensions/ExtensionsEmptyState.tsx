import type { LucideIcon } from "lucide-react";
import styles from "./ExtensionsEmptyState.module.scss";

/**
 * MCP 与 Skills 列表为空时的轻量居中占位区。
 * 保持页面原有工具栏、发现横幅与右上角添加按钮不动，仅优雅承接下方留白，
 * 不重复堆砌主按钮或落地页模块。
 */
export function ExtensionsEmptyState({
  icon: EmptyIcon,
  title,
  description,
}: {
  icon: LucideIcon;
  title: string;
  description: string;
}) {
  return (
    <div className={styles.panel}>
      <span className={styles.iconBadge} aria-hidden="true">
        <EmptyIcon size={20} strokeWidth={1.75} />
      </span>
      <strong className={styles.title}>{title}</strong>
      <p className={styles.description}>{description}</p>
    </div>
  );
}
