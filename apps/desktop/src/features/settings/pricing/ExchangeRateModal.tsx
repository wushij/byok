import { useEffect, useRef, useState } from "react";
import { api } from "../../../shared/api";
import { saveUiPreferences, useUiPreferences } from "../../../shared/store/uiPreferences";
import { Button } from "../../../shared/ui/Button";
import { FormField, TextInput } from "../../../shared/ui/FormControls";
import { Icon } from "../../../shared/ui/Icon";
import { Modal } from "../../../shared/ui/Modal";
import { Segmented } from "../../../shared/ui/Segmented";
import { StatusPill, type StatusTone } from "../../../shared/ui/StatusPill";
import { alertCircleIcon, refreshIcon } from "../../../shared/ui/icons";
import controls from "../../../shared/ui/Controls.module.scss";
import { useMessage } from "../../../shared/ui/message";
import {
  formatExchangeRate,
  isValidUsdToCnyRate,
  MAX_USD_TO_CNY_RATE,
  MIN_USD_TO_CNY_RATE,
  resolveEffectiveUsdToCnyRate,
  resolveExchangeRateMode,
  shouldRefreshExchangeRate,
  USD_TO_CNY_RATE,
  type ExchangeRateMode,
  type ExchangeRateOrigin,
} from "../../home/metrics/tokenCost";
import styles from "./ExchangeRateModal.module.scss";

function sourceDisplayName(source: string | null | undefined): string {
  if (source === "floatrates.com") return "FloatRates";
  if (source === "open.er-api.com") return "ExchangeRate-API";
  return t("本地参考默认值");
}

function formatRelativeUpdateTime(timestampMs: number | null | undefined, nowMs: number): string {
  if (!timestampMs || !Number.isFinite(timestampMs) || timestampMs <= 0) {
    return t("尚未自动同步");
  }
  const diffSec = Math.max(0, Math.floor((nowMs - timestampMs) / 1000));
  if (diffSec < 60) return t("刚刚更新");
  const diffMin = Math.floor(diffSec / 60);
  if (diffMin < 60) return t("{count} 分钟前更新", { count: diffMin });
  const diffHour = Math.floor(diffMin / 60);
  if (diffHour < 24) return t("{count} 小时前更新", { count: diffHour });
  const diffDay = Math.floor(diffHour / 24);
  return t("{count} 天前更新", { count: diffDay });
}

function originPill(origin: ExchangeRateOrigin): { tone: StatusTone; label: string } {
  if (origin === "auto") return { tone: "ok", label: t("自动汇率") };
  if (origin === "manual") return { tone: "info", label: t("手动固定") };
  return { tone: "idle", label: t("默认兜底") };
}

function parseDraftRate(raw: string): { valid: boolean; value: number | null; empty: boolean } {
  const trimmed = raw.trim();
  if (!trimmed) return { valid: true, value: null, empty: true };
  const parsed = Number(trimmed);
  if (!isValidUsdToCnyRate(parsed)) {
    return { valid: false, value: null, empty: false };
  }
  return { valid: true, value: Number(parsed.toFixed(4)), empty: false };
}

export function ExchangeRateModal({
  open,
  onClose,
}: {
  open: boolean;
  onClose: () => void;
}) {
  const prefs = useUiPreferences();
  const message = useMessage();
  const [mode, setMode] = useState<ExchangeRateMode>("auto");
  const [manualDraft, setManualDraft] = useState("");
  const [saving, setSaving] = useState(false);
  const [fetching, setFetching] = useState(false);
  const [fetchError, setFetchError] = useState<string | null>(null);
  const [nowMs, setNowMs] = useState(() => Date.now());
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (!open) return;
    setMode(resolveExchangeRateMode(prefs));
    setManualDraft(
      isValidUsdToCnyRate(prefs.manualUsdToCnyRate)
        ? formatExchangeRate(prefs.manualUsdToCnyRate)
        : "",
    );
    setFetchError(null);
    setNowMs(Date.now());
  }, [open]);

  const parsedManual = parseDraftRate(manualDraft);
  const previewPrefs = {
    ...prefs,
    exchangeRateMode: mode,
    manualUsdToCnyRate: parsedManual.valid ? parsedManual.value : prefs.manualUsdToCnyRate,
  };
  const effective = resolveEffectiveUsdToCnyRate(previewPrefs);
  const pill = originPill(effective.origin);

  const metaText = (() => {
    if (effective.origin === "auto") {
      return `${sourceDisplayName(prefs.exchangeRateSource)} · ${formatRelativeUpdateTime(prefs.exchangeRateFetchedAtMs, nowMs)}`;
    }
    if (effective.origin === "manual") {
      return mode === "auto"
        ? t("自动源暂无缓存，当前使用手动兜底值")
        : t("按手动设定值固定折算");
    }
    return t("未配置自定义值，当前使用默认参考值 {rate}", { rate: USD_TO_CNY_RATE });
  })();

  const canSave = parsedManual.valid && !saving && !fetching;

  const handleFetchNow = async () => {
    if (fetching) return;
    setFetching(true);
    setFetchError(null);
    try {
      const fetched = await api.fetchExchangeRate();
      if (!mountedRef.current) return;
      const saved = await saveUiPreferences({
        autoUsdToCnyRate: fetched.rate,
        exchangeRateFetchedAtMs: fetched.fetched_at_ms,
        exchangeRateSource: fetched.source,
      });
      if (!mountedRef.current) return;
      setNowMs(Date.now());
      if (saved) {
        message(
          t("已更新汇率：1 USD = {rate} CNY", { rate: formatExchangeRate(fetched.rate, 2) }),
        );
      } else {
        setFetchError(t("汇率已拉取，但保存设置失败，请稍后重试"));
      }
    } catch (error) {
      if (!mountedRef.current) return;
      setFetchError(
        error instanceof Error && error.message
          ? error.message
          : t("拉取实时汇率失败，已继续沿用当前汇率"),
      );
    } finally {
      if (mountedRef.current) setFetching(false);
    }
  };

  const handleSave = async () => {
    if (!canSave) return;
    setSaving(true);
    try {
      const ok = await saveUiPreferences({
        exchangeRateMode: mode,
        manualUsdToCnyRate: parsedManual.value,
      });
      if (!ok) {
        message(t("保存汇率设置失败，请稍后重试"), { tone: "error" });
        return;
      }
      if (mode === "auto" && shouldRefreshExchangeRate({ ...prefs, exchangeRateMode: "auto" })) {
        void api.fetchExchangeRate()
          .then(fetched =>
            saveUiPreferences({
              autoUsdToCnyRate: fetched.rate,
              exchangeRateFetchedAtMs: fetched.fetched_at_ms,
              exchangeRateSource: fetched.source,
            }),
          )
          .catch(() => {});
      }
      message(
        t("汇率设置已保存：1 USD = {rate} CNY", { rate: formatExchangeRate(effective.rate, 2) }),
      );
      onClose();
    } finally {
      setSaving(false);
    }
  };

  return (
    <Modal
      open={open}
      compact
      busy={saving}
      title={t("汇率设置")}
      onClose={onClose}
      onSubmit={() => void handleSave()}
      submitLabel={t("保存")}
      submitDisabled={!canSave}
    >
      <div className={styles.body}>
        <div className={styles.heroCard}>
          <div className={styles.heroTop}>
            <div className={styles.heroRate}>
              <span className={styles.heroPrefix}>1 USD =</span>
              <span className={styles.heroValue}>{formatExchangeRate(effective.rate, 2)}</span>
              <span className={styles.heroSuffix}>CNY</span>
            </div>
            <StatusPill tone={pill.tone}>{pill.label}</StatusPill>
          </div>
          <span className={styles.heroMeta}>{metaText}</span>
        </div>

        <FormField label={t("汇率来源")}>
          <Segmented<ExchangeRateMode>
            value={mode}
            ariaLabel={t("汇率来源")}
            disabled={saving}
            options={[
              {
                value: "auto",
                label: t("自动每日获取"),
                title: t("每 12 小时自动更新一次参考汇率"),
              },
              {
                value: "manual",
                label: t("手动固定"),
                title: t("始终使用手动输入的固定汇率"),
              },
            ]}
            onChange={next => {
              setMode(next);
              setFetchError(null);
            }}
          />
        </FormField>

        {mode === "auto" ? (
          <div className={styles.panel}>
            <div className={styles.autoRow}>
              <div className={styles.autoCopy}>
                <span className={styles.autoTitle}>{t("在线自动同步")}</span>
                <span className={styles.autoDesc}>
                  {t("每 12 小时从 ExchangeRate-API 更新一次（失败自动切换 FloatRates）；离线时沿用上次缓存或下方兜底值。")}
                </span>
              </div>
              <Button
                size="small"
                disabled={fetching || saving}
                onClick={() => void handleFetchNow()}
              >
                <Icon
                  icon={refreshIcon}
                  size="0.95em"
                  className={fetching ? controls.spin : undefined}
                />
                <span>{fetching ? t("更新中…") : t("立即更新")}</span>
              </Button>
            </div>
            {fetchError && (
              <div className={styles.errorRow} role="alert">
                <Icon icon={alertCircleIcon} size="1em" className={styles.errorIcon} />
                <span>{fetchError}</span>
              </div>
            )}
            <div className={styles.divider} />
            <FormField
              label={t("离线兜底汇率（可选）")}
              hint={t("仅在首次未联网或缓存无效时使用，留空默认为 {rate}", { rate: USD_TO_CNY_RATE })}
            >
              <div className={styles.inputRow}>
                <div className={styles.rateInputWrap}>
                  <span className={styles.affix}>1 USD =</span>
                  <TextInput
                    type="number"
                    inputMode="decimal"
                    step="0.01"
                    min={MIN_USD_TO_CNY_RATE}
                    max={MAX_USD_TO_CNY_RATE}
                    value={manualDraft}
                    placeholder={String(USD_TO_CNY_RATE)}
                    aria-label={t("离线兜底汇率（可选）")}
                    className={styles.rateInput}
                    onChange={event => setManualDraft(event.target.value)}
                  />
                  <span className={styles.affix}>CNY</span>
                </div>
                {manualDraft.trim() && (
                  <Button
                    size="small"
                    disabled={saving}
                    onClick={() => setManualDraft("")}
                  >
                    {t("恢复默认")}
                  </Button>
                )}
              </div>
            </FormField>
          </div>
        ) : (
          <div className={styles.panel}>
            <FormField
              label={t("固定汇率")}
              hint={t("填写 1 美元折合多少人民币，支持小数点后 4 位")}
            >
              <div className={styles.inputRow}>
                <div className={styles.rateInputWrap}>
                  <span className={styles.affix}>1 USD =</span>
                  <TextInput
                    type="number"
                    inputMode="decimal"
                    step="0.01"
                    min={MIN_USD_TO_CNY_RATE}
                    max={MAX_USD_TO_CNY_RATE}
                    value={manualDraft}
                    placeholder={String(USD_TO_CNY_RATE)}
                    aria-label={t("固定汇率")}
                    className={styles.rateInput}
                    onChange={event => setManualDraft(event.target.value)}
                  />
                  <span className={styles.affix}>CNY</span>
                </div>
                <Button
                  size="small"
                  disabled={saving}
                  onClick={() => setManualDraft(String(USD_TO_CNY_RATE))}
                >
                  {t("默认 {rate}", { rate: USD_TO_CNY_RATE })}
                </Button>
              </div>
            </FormField>
          </div>
        )}

        {!parsedManual.valid && (
          <div className={styles.errorRow} role="alert">
            <Icon icon={alertCircleIcon} size="1em" className={styles.errorIcon} />
            <span>
              {t("请输入 {min} 到 {max} 之间的有效数字", {
                min: MIN_USD_TO_CNY_RATE,
                max: MAX_USD_TO_CNY_RATE,
              })}
            </span>
          </div>
        )}

        <p className={styles.footnote}>
          {t("仅用于单币种模型（如 GPT、Claude、Gemini）的折算显示；已分别维护人民币与美元单价的模型仍优先使用各自的独立官方单价。")}
        </p>
      </div>
    </Modal>
  );
}
