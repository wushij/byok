import { useEffect, useRef } from "react";
import { api } from "../../../shared/api";
import {
  hasLoadedUiPreferences,
  saveUiPreferences,
  useUiPreferences,
} from "../../../shared/store/uiPreferences";
import {
  resolveExchangeRateMode,
  shouldRefreshExchangeRate,
} from "../../home/metrics/tokenCost";

/**
 * 全局自动汇率刷新：
 * 仅在服务端偏好已完成加载、当前处于「自动获取」模式且缓存超过 12 小时时触发一次；
 * 失败静默退回上次缓存或手动兜底值，不弹窗打扰用户。
 */
export function useAutoExchangeRate() {
  const prefs = useUiPreferences();
  const attemptedRef = useRef(false);
  const prefsRef = useRef(prefs);
  prefsRef.current = prefs;
  const mountedRef = useRef(true);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);

  useEffect(() => {
    if (attemptedRef.current) return;
    if (!hasLoadedUiPreferences()) return;
    if (!shouldRefreshExchangeRate(prefs)) return;
    attemptedRef.current = true;
    void (async () => {
      try {
        const fetched = await api.fetchExchangeRate();
        if (!mountedRef.current) return;
        // 请求在途期间用户可能已手动切换到「手动固定」，此时不再写回覆盖。
        if (resolveExchangeRateMode(prefsRef.current) !== "auto") return;
        await saveUiPreferences({
          autoUsdToCnyRate: fetched.rate,
          exchangeRateFetchedAtMs: fetched.fetched_at_ms,
          exchangeRateSource: fetched.source,
        });
      } catch {
        // 静默忽略网络错误，沿用已有缓存或默认 6.7。
      }
    })();
  }, [prefs]);
}
