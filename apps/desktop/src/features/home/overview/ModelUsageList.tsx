import { useEffect, useId, useRef } from "react";
import { useAppStoreSelector } from "../../../shared/store/appStore";
import { formatCompactInteger, formatInteger } from "../../../shared/utils/numberFormat";
import { Meter } from "../../../shared/ui/ProgressRing";
import { useTooltip } from "../../../shared/ui/Tooltip";
import { chartPalette } from "../charts/chartTheme";
import styles from "./ModelUsageList.module.scss";
import { formatMoney, type Currency } from "../metrics/tokenCost";
import type { ModelUsageRow } from "./overviewStats";

function formatShare(share: number, tokens: number) {
  if (tokens <= 0 || share <= 0) return "0%";
  const pct = share * 100;
  if (pct < 1) return "<1%";
  return pct >= 10 ? `${Math.round(pct)}%` : `${pct.toFixed(1)}%`;
}

/**
 * 模型用量排行。
 *
 * 模型库页回答「配了哪些模型」，这里回答「谁在干活」。两者用的是同一份数据，
 * 但问的问题不同，所以放在不同的页面上。
 */
export function ModelUsageList({
  rows,
  currency,
  limit = 5,
  emptyScopeLabel,
  onOpenPricing,
}: {
  rows: ModelUsageRow[];
  currency: Currency;
  limit?: number;
  emptyScopeLabel?: string;
  onOpenPricing?: () => void;
}) {
  useAppStoreSelector((state) => state.theme);
  const palette = chartPalette();
  const { show, hide } = useTooltip();
  const restTooltipId = useId();
  const restRowRef = useRef<HTMLLIElement | null>(null);
  useEffect(() => () => {
    hide();
  }, [hide]);
  if (rows.length === 0) {
    return (
      <div className={styles.emptyState}>
        <div className={styles.emptyCopy}>
          <div className={styles.emptyHeader}>
            <span className={styles.emptyDot} aria-hidden="true" />
            <strong className={styles.emptyTitle}>
              {emptyScopeLabel
                ? t("{scope}没有模型调用", { scope: emptyScopeLabel })
                : t("当前还没有模型调用")}
            </strong>
          </div>
          <p className={styles.emptyDesc}>
            {emptyScopeLabel
              ? t("{scope}内没有可参与分摊的模型调用记录。", { scope: emptyScopeLabel })
              : t("发起任意一次对话后，这里会按消耗排序显示各个模型的分摊占比。")}
          </p>
        </div>
        <div className={styles.emptyTracks} aria-hidden="true">
          <div className={styles.emptyTrackItem}>
            <span className={styles.emptyLabelGhost} style={{ width: "34%" }} />
            <span className={styles.emptyBarGhost} />
          </div>
          <div className={styles.emptyTrackItem}>
            <span className={styles.emptyLabelGhost} style={{ width: "24%" }} />
            <span className={styles.emptyBarGhost} />
          </div>
        </div>
        <div className={styles.note}>{t("按 Token 总量排序，含输入与输出。")}</div>
      </div>
    );
  }
  const visible = rows.slice(0, limit);
  const rest = rows.slice(limit);
  const totalTokens = rows.reduce((total, row) => total + row.tokens, 0);
  const restTokens = rest.reduce((total, row) => total + row.tokens, 0);
  const restCalls = rest.reduce((total, row) => total + row.calls, 0);
  const restShare = totalTokens > 0 ? restTokens / totalTokens : 0;
  const restHasCost = rest.some((row) => row.cost !== undefined);
  const restHasUnpriced = rest.some((row) => row.priced === false);
  const restCost = rest.reduce((total, row) => total + (row.cost ?? 0), 0);
  const restCostSuffix = restHasCost
    ? ` · ${formatMoney(restCost, currency)}`
    : restHasUnpriced
      ? ` · ${t("未定价")}`
      : "";
  const maxRestTokens = rest.reduce((max, row) => Math.max(max, row.tokens), 0);

  const hasUnpriced = rows.some((row) => row.priced === false);

  const openRestTooltip = () => {
    const el = restRowRef.current;
    if (!el || rest.length === 0) return;
    const anchor = {
      getBoundingClientRect: () => el.getBoundingClientRect(),
      contextElement: el,
    };
    show(
      anchor,
      restTooltipId,
      <div className={styles.restTooltip}>
        <div className={styles.restTooltipHead}>
          <span className={styles.restTooltipTitle}>
            {t("其他 {count} 个模型", { count: rest.length })}
          </span>
          <span className={styles.restTooltipSummary}>
            <strong>{formatCompactInteger(restTokens)}</strong>
            <small>
              {t("{calls} 次", { calls: formatInteger(restCalls) })}
              {restCostSuffix}
            </small>
          </span>
        </div>
        <ul className={styles.restTooltipList}>
          {rest.map((row, idx) => {
            const color = palette.series[(limit + idx) % palette.series.length];
            const ratio = maxRestTokens > 0 ? Math.max(0, Math.min(100, (row.tokens / maxRestTokens) * 100)) : 0;
            return (
              <li key={row.key} className={styles.restTooltipItem}>
                <div className={styles.restTooltipRow}>
                  <span className={styles.identity}>
                    <span className={styles.dot} style={{ background: color }} aria-hidden="true" />
                    <span className={styles.restTooltipName} title={row.key}>{row.label}</span>
                    <span className={styles.sharePill}>{formatShare(row.share, row.tokens)}</span>
                  </span>
                  <span className={styles.restTooltipStats}>
                    <strong>{formatCompactInteger(row.tokens)}</strong>
                    <small>
                      {t("{calls} 次", { calls: formatInteger(row.calls) })}
                      {row.cost !== undefined
                        ? ` · ${formatMoney(row.cost, currency)}`
                        : row.priced === false
                          ? ` · ${t("未定价")}`
                          : ""}
                    </small>
                  </span>
                </div>
                <div className={styles.restTooltipTrack} aria-hidden="true">
                  <span className={styles.restTooltipFill} style={{ width: `${ratio}%`, background: color }} />
                </div>
              </li>
            );
          })}
        </ul>
      </div>,
    );
  };

  return <ul className={styles.root}>
    {visible.map((row, index) => {
      const color = palette.series[index % palette.series.length];
      return <li key={row.key} className={styles.item}>
        <div className={styles.topRow}>
          <span className={styles.identity}>
            <span className={styles.dot} style={{ background: color }} aria-hidden="true" />
            <span className={styles.name} title={row.key}>{row.label}</span>
            <span className={styles.sharePill}>{formatShare(row.share, row.tokens)}</span>
          </span>
          <span className={styles.stats}>
            <strong>{formatCompactInteger(row.tokens)}</strong>
            <small>
              {t("{calls} 次", { calls: formatInteger(row.calls) })}
              {row.cost !== undefined
                ? ` · ${formatMoney(row.cost, currency)}`
                : row.priced === false
                  ? ` · ${t("未定价")}`
                  : ""}
            </small>
          </span>
        </div>
        <div className={styles.barRow}>
          <Meter
            height={6}
            total={totalTokens}
            ariaLabel={t("{name} 占全部用量的 {percent}%", { name: row.label, percent: Math.round(row.share * 100) })}
            segments={[{ value: row.tokens, color, label: row.label }]}
          />
        </div>
      </li>;
    })}
    {rest.length > 0 && <li
      ref={restRowRef}
      className={`${styles.item} ${styles.restItem}`}
      tabIndex={0}
      aria-describedby={restTooltipId}
      onPointerEnter={openRestTooltip}
      onPointerLeave={hide}
      onFocus={openRestTooltip}
      onBlur={hide}
      onKeyDown={(event) => {
        if (event.key === "Escape") hide();
      }}
    >
      <div className={styles.topRow}>
        <span className={styles.identity}>
          <span className={styles.dot} style={{ background: "var(--oa-text-muted)" }} aria-hidden="true" />
          <span className={styles.name}>{t("其他 {count} 个模型", { count: rest.length })}</span>
          <span className={styles.sharePill}>{formatShare(restShare, restTokens)}</span>
        </span>
        <span className={styles.stats}>
          <strong>{formatCompactInteger(restTokens)}</strong>
          <small>
            {t("{calls} 次", { calls: formatInteger(restCalls) })}
            {restCostSuffix}
          </small>
        </span>
      </div>
      <div className={styles.barRow}>
        <Meter
          height={6}
          total={totalTokens}
          ariaLabel={t("其他 {count} 个模型", { count: rest.length })}
          segments={[{ value: restTokens, color: "var(--oa-text-muted)", label: t("其他 {count} 个模型", { count: rest.length }) }]}
        />
      </div>
    </li>}
    <li className={styles.note}>
      {hasUnpriced ? (
        <>
          {t("按 Token 总量排序，含输入与输出；未定价模型不计入费用，如需查看价格请")}
          {onOpenPricing
            ? <button type="button" className={styles.pricingLink} onClick={onOpenPricing}>{t("前往定价")}</button>
            : <span>{t("前往设置定价")}</span>}
        </>
      ) : (
        t("按 Token 总量排序，含输入与输出。")
      )}
    </li>
  </ul>;
}
