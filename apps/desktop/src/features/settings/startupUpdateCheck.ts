import { useSyncExternalStore } from "react";
import { hasNativeAppLifecycle } from "../../shared/native/appLifecycle";

/** 静默检查发现的新版本元数据（仅保留轻量字段，检查后立即释放原生更新资源句柄）。 */
export type AvailableUpdate = {
  version: string;
  notes?: string;
  currentVersion?: string;
};

type Snapshot = {
  available: AvailableUpdate | null;
  dismissedVersion: string | null;
};

type RawUpdate = {
  version: string;
  currentVersion?: string;
  body?: string | null;
  close: () => Promise<void>;
};

const INITIAL_CHECK_DELAY_MS = 4_000;
/** 常驻运行时定时复查间隔：1 小时。 */
export const RECHECK_INTERVAL_MS = 60 * 60 * 1_000;
/** 窗口回到前台时的最短补查间隔：15 分钟。 */
export const FOREGROUND_THROTTLE_MS = 15 * 60 * 1_000;
/** 检查失败后的短退避间隔：1 分钟（避免断网时频繁切窗口刷请求，同时不会阻塞 15 分钟）。 */
export const FAILURE_RETRY_COOLDOWN_MS = 60 * 1_000;

let snapshot: Snapshot = { available: null, dismissedVersion: null };
let inFlight = false;
let lastCheckAt = 0;
let lastFailureAt = 0;
let startupTimer: number | null = null;
let recheckTimer: number | null = null;
let foregroundCleanup: (() => void) | null = null;
const listeners = new Set<() => void>();

function emit(next: Snapshot) {
  snapshot = next;
  listeners.forEach((listener) => listener());
}

function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function getSnapshot(): Snapshot {
  return snapshot;
}

/** 订阅当前已发现的可升级版本（无更新或未检测到时返回 null）。 */
export function useAvailableUpdate(): AvailableUpdate | null {
  return useSyncExternalStore(subscribe, () => getSnapshot().available, () => null);
}

/** 当前版本对应的悬浮小提示是否已被用户手动收起。 */
export function useUpdateNoticeDismissed(version: string | undefined): boolean {
  const dismissedVersion = useSyncExternalStore(subscribe, () => getSnapshot().dismissedVersion, () => null);
  return Boolean(version && dismissedVersion === version);
}

/** 同步全局可升级版本状态；版本变更或回退为 null 时自动重置关闭标记。 */
export function reportAvailableUpdate(update: AvailableUpdate | null) {
  const prev = snapshot;
  if (!update) {
    if (prev.available === null && prev.dismissedVersion === null) return;
    emit({ available: null, dismissedVersion: null });
    return;
  }
  const sameVersion = prev.available?.version === update.version;
  const sameNotes = prev.available?.notes === update.notes;
  const sameCurrent = prev.available?.currentVersion === update.currentVersion;
  if (sameVersion && sameNotes && sameCurrent) return;
  emit({
    available: update,
    dismissedVersion: sameVersion ? prev.dismissedVersion : null,
  });
}

/** 收起指定版本的悬浮小提示（Dock 与设置页圆点仍保留直到完成升级）。 */
export function dismissUpdateNotice(version: string) {
  if (snapshot.dismissedVersion === version) return;
  emit({ ...snapshot, dismissedVersion: version });
}

/** 重置内部状态（仅用于单元测试隔离）。 */
export function resetAvailableUpdateStateForTests() {
  if (startupTimer !== null) {
    globalThis.clearTimeout(startupTimer);
    startupTimer = null;
  }
  if (recheckTimer !== null) {
    globalThis.clearInterval(recheckTimer);
    recheckTimer = null;
  }
  if (foregroundCleanup) {
    foregroundCleanup();
    foregroundCleanup = null;
  }
  inFlight = false;
  lastCheckAt = 0;
  lastFailureAt = 0;
  snapshot = { available: null, dismissedVersion: null };
  listeners.forEach((listener) => listener());
}

/** 执行一次静默更新检查；网络错误或清单缺失均静默跳过，绝不打断当前操作。 */
export async function runSilentUpdateCheck(
  checker?: () => Promise<RawUpdate | null>,
  now = Date.now(),
): Promise<AvailableUpdate | null> {
  if (inFlight) return snapshot.available;
  inFlight = true;
  let handle: RawUpdate | null = null;
  try {
    const check = checker ?? (await import("@tauri-apps/plugin-updater")).check;
    handle = await check();
    lastCheckAt = now;
    lastFailureAt = 0;
    if (!handle) {
      reportAvailableUpdate(null);
      return null;
    }
    const found: AvailableUpdate = {
      version: handle.version,
      notes: handle.body?.trim() || undefined,
      currentVersion: handle.currentVersion,
    };
    reportAvailableUpdate(found);
    return found;
  } catch {
    lastFailureAt = now;
    return null;
  } finally {
    inFlight = false;
    if (handle) {
      void handle.close().catch(() => {});
    }
  }
}

/** 窗口回到前台时按 15 分钟节流补查；首检失败仅短退避 1 分钟，同时防御时钟回拨。 */
export function recheckIfStale(
  now = Date.now(),
  checker?: () => Promise<RawUpdate | null>,
): Promise<AvailableUpdate | null> | null {
  if (inFlight) return null;
  if (typeof document !== "undefined" && document.hidden) return null;
  // 启动首检既没成功也没失败过（lastCheckAt === 0 && lastFailureAt === 0）时不抢跑。
  if (lastCheckAt === 0 && lastFailureAt === 0) return null;
  if (lastFailureAt > 0 && now >= lastFailureAt && now - lastFailureAt < FAILURE_RETRY_COOLDOWN_MS) {
    return null;
  }
  if (lastCheckAt > 0 && now >= lastCheckAt && now - lastCheckAt < FOREGROUND_THROTTLE_MS) {
    return null;
  }
  return runSilentUpdateCheck(checker, now);
}

/**
 * 启动后延迟静默检查一次更新，每 1 小时在页面可见时低调复查，
 * 并在窗口回到前台时按 15 分钟节流补查。
 * 浏览器预览与非桌面环境直接跳过，零副作用。
 */
export async function checkForUpdatesAtStartup() {
  if (!hasNativeAppLifecycle() || startupTimer !== null || recheckTimer !== null || foregroundCleanup !== null) {
    return;
  }
  startupTimer = globalThis.setTimeout(() => {
    startupTimer = null;
    void runSilentUpdateCheck();
  }, INITIAL_CHECK_DELAY_MS);
  recheckTimer = globalThis.setInterval(() => {
    if (typeof document !== "undefined" && document.hidden) return;
    void runSilentUpdateCheck();
  }, RECHECK_INTERVAL_MS);

  const onForeground = () => {
    void recheckIfStale();
  };
  const hasWindow = typeof window !== "undefined";
  const hasDocument = typeof document !== "undefined";
  if (hasWindow) window.addEventListener("focus", onForeground);
  if (hasDocument) document.addEventListener("visibilitychange", onForeground);
  foregroundCleanup = () => {
    if (hasWindow) window.removeEventListener("focus", onForeground);
    if (hasDocument) document.removeEventListener("visibilitychange", onForeground);
  };
}
