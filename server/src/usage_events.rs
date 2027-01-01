//! 用量统计与调用日志的实时变更通知（参考 CC Switch `usage_events.rs`）。
//!
//! 设计要点：
//! - 任意写入路径（BYOK 转发、外部会话同步、清空/重扫）只需调用 `notify_log_recorded()`；
//! - 内部通过 `AtomicBool` + `200ms` 防抖窗口合并突发写入，避免流式/批量场景下重复刷盘重查；
//! - 无订阅者时零序列化开销，绝不阻塞写入线程；
//! - 通过 `tokio::sync::watch<u64>` 向 SSE `/__byok-api__/api/events` 广播单调版本号，
//!   天然合并慢消费者错过的多次失效信号，避免 `Lagged` 突发连击；
//! - 附带独立的停机代际通知，服务退出时立即结束活跃 SSE 流，避免优雅停机超时卡死。

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        OnceLock,
    },
    time::Duration,
};

use tokio::sync::watch;

/// 防抖合并窗口：200ms 内连续落盘的多条记录合并为一次广播。
const DEBOUNCE_WINDOW: Duration = Duration::from_millis(200);

static EVENT_TX: OnceLock<watch::Sender<u64>> = OnceLock::new();
static SHUTDOWN_TX: OnceLock<watch::Sender<u64>> = OnceLock::new();
static EMIT_SCHEDULED: AtomicBool = AtomicBool::new(false);

fn event_sender() -> &'static watch::Sender<u64> {
    EVENT_TX.get_or_init(|| watch::channel(0).0)
}

fn shutdown_sender() -> &'static watch::Sender<u64> {
    SHUTDOWN_TX.get_or_init(|| watch::channel(0).0)
}

/// 订阅日志变更版本号。
pub fn subscribe() -> watch::Receiver<u64> {
    event_sender().subscribe()
}

/// 订阅服务停机代际号（每次停机自增，避免单次停机永久污染同进程后续测试/实例）。
pub fn subscribe_shutdown() -> watch::Receiver<u64> {
    shutdown_sender().subscribe()
}

/// 通知当前所有活跃的 SSE 订阅流立即收尾关闭。
pub fn notify_shutdown() {
    shutdown_sender().send_modify(|gen| *gen = gen.wrapping_add(1));
}

/// 通知前端有新的调用记录或外部日志落盘。
///
/// 内部 200ms 防抖合并；若无 Tokio 运行时（如纯同步单测）或当前无订阅者则立即返回。
pub fn notify_log_recorded() {
    let tx = event_sender();
    if tx.receiver_count() == 0 {
        return;
    }
    if EMIT_SCHEDULED.swap(true, Ordering::AcqRel) {
        return;
    }
    let Ok(handle) = tokio::runtime::Handle::try_current() else {
        EMIT_SCHEDULED.store(false, Ordering::Release);
        return;
    };
    handle.spawn(async move {
        tokio::time::sleep(DEBOUNCE_WINDOW).await;
        // 必须先清标记再广播：若 send 期间恰好有新一笔写入，可重新调度下一轮而不丢通知。
        EMIT_SCHEDULED.store(false, Ordering::Release);
        tx.send_modify(|seq| *seq = seq.wrapping_add(1));
    });
}
