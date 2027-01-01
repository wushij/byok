import { useEffect } from "react";
import { api, type SyncRunReport } from "../api";

/** 外部日志发生变化（新增记录或消影变更）时派发，驱动概览与调用页重查统计。 */
export const EXTERNAL_USAGE_UPDATED_EVENT = "byok:external-usage-updated";
/** 外部日志完成检查但无新增数据时派发，仅用于更新“上次同步”时间戳，不重查整页 SQLite。 */
export const EXTERNAL_USAGE_CHECKED_EVENT = "byok:external-usage-checked";

export const DEFAULT_FOREGROUND_SYNC_SECONDS = 5;
export const FOREGROUND_SYNC_COOLDOWN_MS = 3_000;
export const FOREGROUND_SYNC_SLOW_MS = 3_000;
export const FOREGROUND_SYNC_BACKOFF_MS = 30_000;

export type ExternalUsageSyncOptions = {
  silent?: boolean;
  force?: boolean;
  /** 可选覆盖静默冷却窗口（毫秒）；未传时使用协调器默认冷却。 */
  cooldownMs?: number;
};

export type ExternalUsageSyncCoordinatorDeps = {
  syncFn: () => Promise<SyncRunReport>;
  nowFn?: () => number;
  cooldownMs?: number;
  slowThresholdMs?: number;
  backoffMs?: number;
  onUpdated?: (report: SyncRunReport) => void;
  onChecked?: (report: SyncRunReport) => void;
  onWarn?: (detail: unknown) => void;
};

/** 判断本轮同步是否真正产生了影响统计结果的新记录或消影记录。 */
export function hasExternalUsageChanges(report: SyncRunReport): boolean {
  return report.inserted > 0 || report.shadowed > 0;
}

/**
 * 外部会话日志同步协调器：
 * - 单飞去重：并发请求复用同一个在途 Promise，避免多页面与手动按钮重复触发；
 * - 冷却防抖：静默扫描在冷却窗口内跳过，防止切换路由/焦点抖动时反复扫盘；
 * - 退避保护：单轮耗时超过阈值或出错时拉长冷却至 30 秒，避免慢盘拖卡；
 * - 按需刷新：仅在确实有新记录或消影变化时触发 `onUpdated`。
 */
export function createExternalUsageSyncCoordinator(deps: ExternalUsageSyncCoordinatorDeps) {
  const nowFn = deps.nowFn ?? (() => Date.now());
  const cooldownMs = deps.cooldownMs ?? FOREGROUND_SYNC_COOLDOWN_MS;
  const slowThresholdMs = deps.slowThresholdMs ?? FOREGROUND_SYNC_SLOW_MS;
  const backoffMs = deps.backoffMs ?? FOREGROUND_SYNC_BACKOFF_MS;

  let pending: Promise<SyncRunReport> | null = null;
  let lastStartedAtMs = 0;
  let backoffUntilMs = 0;

  const run = async (options: ExternalUsageSyncOptions = {}): Promise<SyncRunReport | null> => {
    const silent = options.silent ?? false;
    const force = options.force ?? !silent;

    if (pending) {
      try {
        return await pending;
      } catch (cause) {
        if (silent) return null;
        throw cause;
      }
    }

    const now = nowFn();
    const effectiveCooldownMs = options.cooldownMs ?? cooldownMs;
    if (silent && !force) {
      if (now < backoffUntilMs) return null;
      if (lastStartedAtMs > 0 && now - lastStartedAtMs < effectiveCooldownMs) return null;
    }

    lastStartedAtMs = now;
    const request = deps.syncFn()
      .then((report) => {
        const finishedNow = nowFn();
        const elapsed = finishedNow - now;
        if (elapsed >= slowThresholdMs || report.errors.length > 0) {
          backoffUntilMs = finishedNow + backoffMs;
          if (silent && report.errors.length > 0) {
            deps.onWarn?.(report.errors);
          }
        } else {
          backoffUntilMs = 0;
        }
        if (hasExternalUsageChanges(report)) {
          deps.onUpdated?.(report);
        } else {
          deps.onChecked?.(report);
        }
        return report;
      })
      .catch((cause) => {
        backoffUntilMs = nowFn() + backoffMs;
        if (silent) {
          deps.onWarn?.(cause);
        }
        throw cause;
      })
      .finally(() => {
        pending = null;
      });

    pending = request;
    try {
      return await request;
    } catch (cause) {
      if (silent) return null;
      throw cause;
    }
  };

  return { run };
}

function dispatchWindowEvent(name: string, detail?: unknown) {
  if (typeof window === "undefined" || typeof window.dispatchEvent !== "function") return;
  if (detail === undefined) {
    window.dispatchEvent(new Event(name));
  } else {
    window.dispatchEvent(new CustomEvent(name, { detail }));
  }
}

const sharedCoordinator = createExternalUsageSyncCoordinator({
  syncFn: () => api.syncExternalUsage(),
  onUpdated: () => dispatchWindowEvent(EXTERNAL_USAGE_UPDATED_EVENT),
  onChecked: (report) => dispatchWindowEvent(EXTERNAL_USAGE_CHECKED_EVENT, report.finished_at_ms),
  onWarn: (detail) => console.warn("[external-usage] 前台自动同步遇到异常", detail),
});

/** 复用模块级单飞锁执行一次外部会话日志同步。 */
export function runExternalUsageSync(options?: ExternalUsageSyncOptions): Promise<SyncRunReport | null> {
  return sharedCoordinator.run(options);
}

function isWindowActive(): boolean {
  if (typeof document === "undefined") return false;
  if (document.visibilityState !== "visible") return false;
  return typeof document.hasFocus === "function" ? document.hasFocus() : true;
}

/**
 * 适配 `keepalive-for-react` 的前台秒级增量加扫 Hook：
 * - 仅在目标路由激活、总开关开启、间隔 > 0 且窗口可见获焦时运行；
 * - 进入页面或切回窗口焦点立即补扫（带 3 秒冷却防抖）；
 * - 离开页面、隐藏或失焦时立刻停止定时器，避免无效磁盘 IO。
 */
export function useExternalUsageAutoSync(options: {
  active: boolean;
  enabled: boolean;
  intervalSeconds: number;
}) {
  const { active, enabled, intervalSeconds } = options;

  useEffect(() => {
    if (!active || !enabled || intervalSeconds <= 0) return;
    let disposed = false;
    let timer: number | null = null;
    const intervalMs = intervalSeconds * 1_000;
    // 默认 5s 及以上维持 3s 冷却；仅当用户主动选择 2s 时自适应缩至 1.6s，避免定时器触发被冷却误吞。
    const effectiveCooldownMs = Math.min(FOREGROUND_SYNC_COOLDOWN_MS, Math.max(1_000, intervalMs - 400));

    const trigger = () => {
      if (disposed || !isWindowActive()) return;
      void runExternalUsageSync({ silent: true, cooldownMs: effectiveCooldownMs });
    };

    const stopTimer = () => {
      if (timer !== null) {
        window.clearInterval(timer);
        timer = null;
      }
    };

    const syncTimerState = (triggerNow: boolean) => {
      if (disposed) return;
      if (isWindowActive()) {
        if (triggerNow) trigger();
        if (timer === null) {
          timer = window.setInterval(trigger, intervalMs);
        }
      } else {
        stopTimer();
      }
    };

    const handleVisibilityOrFocus = () => syncTimerState(true);
    const handleBlur = () => stopTimer();

    syncTimerState(true);
    window.addEventListener("focus", handleVisibilityOrFocus);
    window.addEventListener("blur", handleBlur);
    document.addEventListener("visibilitychange", handleVisibilityOrFocus);

    return () => {
      disposed = true;
      stopTimer();
      window.removeEventListener("focus", handleVisibilityOrFocus);
      window.removeEventListener("blur", handleBlur);
      document.removeEventListener("visibilitychange", handleVisibilityOrFocus);
    };
  }, [active, enabled, intervalSeconds]);
}
