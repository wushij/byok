import { Icon } from "./Icon";
import { resolveSourceIcon } from "../utils/sourceIcons";
import styles from "./SourceIcon.module.scss";

export function SourceIcon({
  sourceId,
  size = "1.1em",
  className,
}: {
  sourceId: string;
  size?: `${number}em` | "100%";
  className?: string;
}) {
  const spec = resolveSourceIcon(sourceId);
  return (
    <span
      className={[styles.root, className].filter(Boolean).join(" ")}
      data-tile={spec.tile || undefined}
      data-accent={spec.accent || undefined}
      aria-hidden="true"
    >
      <Icon
        icon={spec.icon}
        src={spec.src}
        size={spec.tile ? "100%" : size}
      />
      {spec.terminalBadge && (
        <span className={styles.terminal}>&gt;_</span>
      )}
    </span>
  );
}
