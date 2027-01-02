import { useI18n } from "../../i18n/store";
import { saveUiPreferences, useUiPreferences } from "../store/uiPreferences";
import {
  currencyOf,
  formatExchangeRate,
  resolveEffectiveUsdToCnyRate,
  resolveExchangeRateMode,
  type Currency,
  type ExchangeRateMode,
  type ExchangeRateOrigin,
} from "../../features/home/metrics/tokenCost";
import styles from "./CurrencySwitch.module.scss";

/** 全局生效的展示与计价币种（显式切换优先，否则跟随界面语言）。 */
export function useDisplayCurrency(): Currency {
  const { locale } = useI18n();
  const prefs = useUiPreferences();
  return currencyOf(locale, prefs.displayCurrency);
}

/** 全局生效的 USD -> CNY 折算汇率快照（随偏好变更实时更新）。 */
export function useExchangeRate(): {
  rate: number;
  origin: ExchangeRateOrigin;
  mode: ExchangeRateMode;
  source: string | null;
  fetchedAtMs: number | null;
  manualRate: number | null;
} {
  const prefs = useUiPreferences();
  const { rate, origin } = resolveEffectiveUsdToCnyRate(prefs);
  return {
    rate,
    origin,
    mode: resolveExchangeRateMode(prefs),
    source: prefs.exchangeRateSource ?? null,
    fetchedAtMs: prefs.exchangeRateFetchedAtMs ?? null,
    manualRate: prefs.manualUsdToCnyRate ?? null,
  };
}

export function setDisplayCurrency(currency: Currency) {
  void saveUiPreferences({ displayCurrency: currency });
}

export function CurrencySwitch({ compact = false }: { compact?: boolean }) {
  const currency = useDisplayCurrency();
  const { rate, origin } = useExchangeRate();
  const originLabel = origin === "auto"
    ? t("自动")
    : origin === "manual"
      ? t("手动")
      : t("默认");
  const rateHint = t("当前汇率：1 USD = {rate} CNY（{origin}）", {
    rate: formatExchangeRate(rate, 2),
    origin: originLabel,
  });

  return (
    <div
      className={compact ? `${styles.group} ${styles.compact}` : styles.group}
      role="group"
      aria-label={t("计价币种")}
      title={rateHint}
    >
      <button
        type="button"
        className={styles.option}
        aria-pressed={currency === "CNY"}
        onClick={() => setDisplayCurrency("CNY")}
      >
        ¥ CNY
      </button>
      <button
        type="button"
        className={styles.option}
        aria-pressed={currency === "USD"}
        onClick={() => setDisplayCurrency("USD")}
      >
        $ USD
      </button>
    </div>
  );
}
