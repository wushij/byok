import { useEffect, useRef } from "react";

/** 服务端通过 SSE 推送的实时日志变更失效信号（已做 200ms 防抖合并）。 */
export const USAGE_LOG_RECORDED_EVENT = "byok:usage-log-recorded";

const USAGE_EVENTS_URL = "/__byok-api__/api/events";
const RECONNECT_BASE_MS = 1_500;
const RECONNECT_MAX_MS = 30_000;

let sharedSource: EventSource | null = null;
let subscriberCount = 0;
let reconnectTimer: number | null = null;
let reconnectAttempt = 0;
let connectingErrors = 0;
let eventsDisabled = false;

/** Demo 模式或无实时流环境禁用真实 SSE 连接，避免对 `/events` 产生无限退避重试。 */
export function setUsageEventsDisabled(disabled: boolean) {
  eventsDisabled = disabled;
  if (disabled) {
    closeSource();
  } else if (subscriberCount > 0) {
    connectSource();
  }
}

function clearReconnectTimer() {
  if (reconnectTimer !== null && typeof window !== "undefined") {
    window.clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
}

function isSupportedRuntime(): boolean {
  return !eventsDisabled && typeof window !== "undefined" && typeof EventSource !== "undefined";
}

function closeSource() {
  clearReconnectTimer();
  connectingErrors = 0;
  if (sharedSource) {
    sharedSource.close();
    sharedSource = null;
  }
}

function scheduleReconnect() {
  if (subscriberCount <= 0 || reconnectTimer !== null || !isSupportedRuntime()) return;
  const delay = Math.min(RECONNECT_MAX_MS, RECONNECT_BASE_MS * 2 ** reconnectAttempt);
  reconnectAttempt = Math.min(reconnectAttempt + 1, 6);
  reconnectTimer = window.setTimeout(() => {
    reconnectTimer = null;
    if (subscriberCount > 0) connectSource();
  }, delay);
}

function connectSource() {
  if (sharedSource || !isSupportedRuntime()) return;
  const source = new EventSource(USAGE_EVENTS_URL);
  sharedSource = source;

  source.addEventListener("open", () => {
    if (sharedSource !== source) return;
    reconnectAttempt = 0;
    connectingErrors = 0;
  });

  source.addEventListener("usage-log-recorded", () => {
    if (sharedSource !== source) return;
    window.dispatchEvent(new Event(USAGE_LOG_RECORDED_EVENT));
  });

  source.addEventListener("error", () => {
    if (sharedSource !== source) return;
    // 浏览器在 CONNECTING 态下会固定约 3s 无限重试；连续失败后主动关闭并改为指数退避，防止空转刷错。
    if (source.readyState === EventSource.CLOSED) {
      sharedSource = null;
      scheduleReconnect();
      return;
    }
    connectingErrors += 1;
    if (connectingErrors >= 2) {
      connectingErrors = 0;
      source.close();
      sharedSource = null;
      scheduleReconnect();
    }
  });
}

function retainUsageEvents() {
  subscriberCount += 1;
  if (subscriberCount === 1 && isSupportedRuntime()) {
    reconnectAttempt = 0;
    connectSource();
  }
}

function releaseUsageEvents() {
  subscriberCount = Math.max(0, subscriberCount - 1);
  if (subscriberCount === 0) {
    closeSource();
  }
}

/**
 * 订阅服务端 SSE `usage-log-recorded` 实时变更事件（全应用共享一条 `EventSource` 连接）。
 *
 * - `active` 为 `false` 时自动释放引用，适配 `keepalive-for-react` 路由缓存；
 * - 无 `EventSource` 的测试环境会安全跳过，调用方仍保留轻量轮询作为断连兜底。
 */
export function useUsageLogRecorded(active: boolean, onRecorded: () => void) {
  const handlerRef = useRef(onRecorded);
  handlerRef.current = onRecorded;

  useEffect(() => {
    if (!active || typeof window === "undefined" || typeof EventSource === "undefined") return;
    const listener = () => handlerRef.current();
    retainUsageEvents();
    window.addEventListener(USAGE_EVENTS_URL, listener);
    window.addEventListener(USAGE_LOG_RECORDED_EVENT, listener);
    return () => {
      window.removeEventListener(USAGE_EVENTS_URL, listener);
      window.removeEventListener(USAGE_LOG_RECORDED_EVENT, listener);
      releaseUsageEvents();
    };
  }, [active]);
}
