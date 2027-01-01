import { Info } from "lucide-react";
import controls from "../../shared/ui/Controls.module.scss";
import styles from "./DiscoveryBanner.module.scss";

export function DiscoveryBanner({
  title,
  detail,
  primaryLabel,
  onPrimary,
  ignoreLabel,
  onIgnore,
  busy = false,
}: {
  title: string;
  detail?: string;
  primaryLabel: string;
  onPrimary: () => void;
  ignoreLabel: string;
  onIgnore: () => void;
  busy?: boolean;
}) {
  return (
    <div className={styles.banner} role="status">
      <div className={styles.info}>
        <span className={styles.iconWrap} aria-hidden="true">
          <Info size={15} strokeWidth={2} />
        </span>
        <div className={styles.text}>
          <span className={styles.title}>{title}</span>
          {detail && <span className={styles.detail}>{detail}</span>}
        </div>
      </div>
      <div className={styles.actions}>
        <button
          type="button"
          className={`${controls.secondary} ${controls.small}`}
          disabled={busy}
          onClick={onPrimary}
        >
          {primaryLabel}
        </button>
        <button
          type="button"
          className={styles.ignoreBtn}
          disabled={busy}
          onClick={onIgnore}
        >
          {ignoreLabel}
        </button>
      </div>
    </div>
  );
}
