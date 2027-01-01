import { useI18n } from "../../i18n/store";
import { saveUiPreferences, useUiPreferences } from "../store/uiPreferences";
import { currencyOf, USD_TO_CNY_RATE, type Currency } from "../../features/home/metrics/tokenCost";
import styles from "./CurrencySwitch.module.scss";

/** 全局生效的展示与计价币种（显式切换优先，否则跟随界面语言）。 */
export function useDisplayCurrency(): Currency {
  const { locale } = useI18n();
  const prefs = useUiPreferences();
  return currencyOf(locale, prefs.displayCurrency);
}

export function setDisplayCurrency(currency: Currency) {
  void saveUiPreferences({ displayCurrency: currency });
}

export function CurrencySwitch({ compact = false }: { compact?: boolean }) {
  const currency = useDisplayCurrency();
  const rateHint = t("参考汇率：1 USD = {rate} CNY", { rate: USD_TO_CNY_RATE });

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
