import type { LlmCall } from "../../../shared/api";
import { useI18n } from "../../../i18n/store";
import { callClientLabel, callStatusLabel, callStatusTone } from "../../../shared/utils/callStatus";
import { formatCompactInteger } from "../../../shared/utils/numberFormat";
import { formatDuration, formatRelativeTime } from "../../../shared/utils/relativeTime";
import { callCacheHitSummary, formatTokenSpeed, outputTokensPerSec } from "../../calls/callMetrics";
import { Icon } from "../../../shared/ui/Icon";
import { chevronRightIcon } from "../../../shared/ui/icons";
import styles from "./RecentCalls.module.scss";

/**
 * 最近几条调用。
 *
 * 图表回答「这段时间用了多少」，回答不了「刚刚发生了什么」——而后者才是打开这个
 * 页面时最常想知道的事。所以把调用记录按时间倒序取前几条，和图表并排放。
 */
export function RecentCalls({ calls, limit = 6, onOpen }: {
  calls: LlmCall[];
  limit?: number;
  onOpen: (call: LlmCall) => void;
}) {
  const { locale } = useI18n();
  const rows = calls.slice(0, limit);
  if (rows.length === 0) {
    return (
      <div className={styles.emptyState}>
        <div className={styles.emptyHeader}>
          <span className={styles.emptyDot} aria-hidden="true" />
          <strong className={styles.emptyTitle}>{t("还没有调用记录")}</strong>
        </div>
        <p className={styles.emptyDesc}>{t("接好模型后，这里会实时出现每一次调用。")}</p>
      </div>
    );
  }
  return <ul className={styles.root}>
    {rows.map((call) => {
      const tokens = call.total_tokens ?? (call.input_tokens ?? 0) + (call.output_tokens ?? 0);
      const outputTokens = call.output_tokens ?? 0;
      const tone = callStatusTone(call.status);
      const showStatusTag = call.status !== "completed";
      const speed = outputTokensPerSec(call);
      const cache = callCacheHitSummary(call);
      return <li key={call.call_id}>
        <button type="button" className={styles.row} onClick={() => onOpen(call)}>
          <span className={styles.tone} data-tone={tone} aria-hidden="true" />
          <span className={styles.identity}>
            <span className={styles.titleLine}>
              <span className={styles.name}>{call.display_name || call.model_id}</span>
              <span className={styles.clientBadge}>{callClientLabel(call.client_source)}</span>
              {showStatusTag && <span className={styles.statusTag} data-tone={tone}>{callStatusLabel(call.status)}</span>}
            </span>
            <span className={styles.meta}>
              <span>{formatRelativeTime(call.created_at_ms, locale)}</span>
              {call.duration_ms !== null && <span>{formatDuration(call.duration_ms)}</span>}
              {call.ttft_ms !== null && call.ttft_ms > 0 && <span>{t("首字 {time}", { time: formatDuration(call.ttft_ms) })}</span>}
              {speed !== null && <span>{formatTokenSpeed(speed)} t/s</span>}
              {cache !== null && <span>{cache.hit ? t("缓存 {pct}%", { pct: cache.percent }) : t("未命中")}</span>}
            </span>
          </span>
          <span className={styles.metrics}>
            <strong className={styles.tokens}>{tokens > 0 ? formatCompactInteger(tokens) : "—"}</strong>
            {(outputTokens > 0 || tokens > 0) && (
              <small className={styles.tokensSub}>
                {outputTokens > 0
                  ? t("输出 {tokens}", { tokens: formatCompactInteger(outputTokens) })
                  : "Token"}
              </small>
            )}
          </span>
          <span className={styles.open} aria-hidden="true">
            <Icon icon={chevronRightIcon} size="0.95em" />
          </span>
        </button>
      </li>;
    })}
  </ul>;
}
