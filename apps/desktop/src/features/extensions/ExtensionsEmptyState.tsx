import type { ReactNode } from "react";
import type { LucideIcon } from "lucide-react";
import styles from "./ExtensionsEmptyState.module.scss";

export type EmptyGuideStep = {
  title: string;
  detail?: string;
};

/**
 * 列表为空或加载中时的轻量居中占位区（MCP、Skills 与模型库共用）。
 * 保持页面原有工具栏与右上角操作按钮不动，仅优雅承接下方留白，
 * 不重复堆砌主按钮或落地页模块；需要分步引导时可通过 `steps` 传入轻量三步卡片。
 */
export function ExtensionsEmptyState({
  icon: EmptyIcon,
  iconClassName,
  title,
  description,
  steps,
  actions,
}: {
  icon: LucideIcon;
  iconClassName?: string;
  title: string;
  description?: string;
  steps?: EmptyGuideStep[];
  actions?: ReactNode;
}) {
  return (
    <div className={styles.panel}>
      <span className={styles.iconBadge} aria-hidden="true">
        <EmptyIcon size={20} strokeWidth={1.75} className={iconClassName} />
      </span>
      <strong className={styles.title}>{title}</strong>
      {description && <p className={styles.description}>{description}</p>}
      {steps && steps.length > 0 && (
        <ol className={styles.steps}>
          {steps.map((step, index) => (
            <li key={step.title} className={styles.step}>
              <span className={styles.stepIndex} aria-hidden="true">{index + 1}</span>
              <span className={styles.stepText}>
                <span className={styles.stepTitle}>{step.title}</span>
                {step.detail && <span className={styles.stepDetail}>{step.detail}</span>}
              </span>
            </li>
          ))}
        </ol>
      )}
      {actions && <div className={styles.actions}>{actions}</div>}
    </div>
  );
}
