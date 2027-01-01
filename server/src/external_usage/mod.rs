//! 外部 Agent 会话日志采集与同步域：总开关、20 个 Agent 独立开关、目录探测与单飞调度。

pub mod adapters;
pub mod codex_pricing;
pub mod cursor;
pub mod normalize;

use std::{path::PathBuf, sync::Arc, time::Duration};

use serde::Serialize;
use tokio::sync::{Mutex, RwLock};

use crate::{
    store::{now_ms, ExternalStorageStats, ExternalUsageSettings, Store},
    Result,
};

/// 单个外部 Agent 的静态元数据与本机探测状态。
#[derive(Clone, Debug, Serialize)]
pub struct ExternalSourceDescriptor {
    pub id: &'static str,
    pub label: &'static str,
    /// `true` 表示当前版本已实现解析适配器；`false` 为预留开关位（待真实样本核验后接入）。
    pub implemented: bool,
    pub token_semantics: Option<i64>,
    pub group: &'static str,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExternalSourceStatus {
    pub id: String,
    pub label: String,
    pub implemented: bool,
    pub enabled: bool,
    pub detected: bool,
    pub detected_files: usize,
    pub synced_files: i64,
    pub calls: i64,
    pub shadowed_calls: i64,
    pub root_hint: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SyncRunReport {
    pub started_at_ms: i64,
    pub finished_at_ms: i64,
    pub scanned_files: usize,
    pub inserted: usize,
    pub dedup_skipped: usize,
    pub shadowed: usize,
    pub errors: Vec<String>,
    /// 若同步锁被其他任务占用而提前返回，标记为 `true`，避免前端把旧报告误报为本次同步完成。
    #[serde(default)]
    pub busy_skipped: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ExternalUsageStatus {
    pub settings: ExternalUsageSettings,
    pub syncing: bool,
    pub last_synced_at_ms: Option<i64>,
    pub last_report: Option<SyncRunReport>,
    pub storage: ExternalStorageStats,
    pub sources: Vec<ExternalSourceStatus>,
}

/// 对应 CC Switch 主栏 17 个图标 + 侧栏 3 个扩展项。
pub const SOURCE_DESCRIPTORS: &[ExternalSourceDescriptor] = &[
    ExternalSourceDescriptor {
        id: "claude_code",
        label: "Claude Code",
        implemented: true,
        token_semantics: Some(0),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "opencode",
        label: "OpenCode",
        implemented: true,
        token_semantics: Some(0),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "deepseek_harness",
        label: "DeepSeek Harness",
        implemented: true,
        token_semantics: Some(0),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "antigravity",
        label: "Antigravity",
        implemented: true,
        token_semantics: Some(2),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "workbuddy",
        label: "WorkBuddy",
        implemented: true,
        token_semantics: Some(1),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "zcode",
        label: "ZCode",
        implemented: true,
        token_semantics: Some(1),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "qoder_cli",
        label: "Qoder CLI",
        implemented: true,
        token_semantics: Some(1),
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "codex",
        label: "Codex",
        implemented: true,
        token_semantics: Some(1),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "gemini_cli",
        label: "Gemini CLI",
        implemented: true,
        token_semantics: Some(1),
        group: "primary",
    },
    ExternalSourceDescriptor {
        id: "grok_build",
        label: "Grok Build",
        implemented: false,
        token_semantics: Some(1),
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "pi",
        label: "Pi",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "minimax_code",
        label: "MiniMax Code",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "kimi_code",
        label: "Kimi Code",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "oh_my_pi",
        label: "Oh My Pi",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "github_copilot_cli",
        label: "GitHub Copilot CLI",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "codebuddy_cli",
        label: "CodeBuddy CLI",
        implemented: true,
        token_semantics: Some(1),
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "step_code",
        label: "Step Code",
        implemented: false,
        token_semantics: None,
        group: "ecosystem",
    },
    ExternalSourceDescriptor {
        id: "claude_desktop",
        label: "Claude Desktop",
        implemented: false,
        token_semantics: None,
        group: "extended",
    },
    ExternalSourceDescriptor {
        id: "openclaw",
        label: "OpenClaw",
        implemented: false,
        token_semantics: None,
        group: "extended",
    },
    ExternalSourceDescriptor {
        id: "hermes",
        label: "Hermes",
        implemented: false,
        token_semantics: None,
        group: "extended",
    },
];

#[derive(Clone)]
pub struct ExternalUsageService {
    store: Store,
    sync_lock: Arc<Mutex<()>>,
    probe_lock: Arc<Mutex<()>>,
    state: Arc<RwLock<RuntimeState>>,
}

const PROBE_CACHE_TTL_MS: i64 = 60_000;

struct SyncingGuard {
    state: Arc<RwLock<RuntimeState>>,
    run_id: u64,
    finished: bool,
}

impl SyncingGuard {
    fn disarm(&mut self) {
        self.finished = true;
    }
}

impl Drop for SyncingGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let run_id = self.run_id;
        // 请求被取消或任务异常终止时，仅当仍是本轮 run_id 才复位 syncing，避免跨轮误抹下一轮同步状态。
        if let Ok(mut rt) = self.state.try_write() {
            if rt.active_run_id == run_id {
                rt.syncing = false;
                rt.active_run_id = 0;
            }
        } else {
            let state = Arc::clone(&self.state);
            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                handle.spawn(async move {
                    let mut rt = state.write().await;
                    if rt.active_run_id == run_id {
                        rt.syncing = false;
                        rt.active_run_id = 0;
                    }
                });
            }
        }
    }
}

type ProbeEntry = (&'static str, bool, usize, String);

#[derive(Default)]
struct RuntimeState {
    syncing: bool,
    active_run_id: u64,
    next_run_id: u64,
    last_report: Option<SyncRunReport>,
    last_completed_at_ms: Option<i64>,
    /// 本机外部工具目录探测结果短时缓存（避免 10 秒轮询频繁递归扫数万个 CodeBuddy 文件）。
    probe_cache: Option<(i64, Vec<ProbeEntry>)>,
    probe_generation: u64,
}

impl ExternalUsageService {
    pub fn new(store: Store) -> Self {
        Self {
            store,
            sync_lock: Arc::new(Mutex::new(())),
            probe_lock: Arc::new(Mutex::new(())),
            state: Arc::new(RwLock::new(RuntimeState::default())),
        }
    }

    /// 清空外部日志记录（与同步任务互斥，防止后台旧批次写回已清数据或旧游标）。
    pub async fn clear(&self, reset_cursors: bool) -> Result<ExternalStorageStats> {
        let _lock_guard = self.sync_lock.lock().await;
        self.store.clear_external_usage(reset_cursors).await?;
        let mut rt = self.state.write().await;
        rt.probe_cache = None;
        rt.probe_generation = rt.probe_generation.wrapping_add(1);
        drop(rt);
        crate::usage_events::notify_log_recorded();
        self.store.external_storage_stats().await
    }

    /// 启动轻量后台调度：总开关关闭时零磁盘 IO。
    pub fn spawn_scheduler(&self) {
        let service = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let mut last_run_ms: Option<i64> = None;
            loop {
                let settings = match service.store.external_usage_settings().await {
                    Ok(s) => s,
                    Err(_) => {
                        tokio::time::sleep(Duration::from_secs(60)).await;
                        continue;
                    }
                };
                if settings.enabled && settings.sync_interval_minutes > 0 {
                    let due_ms = (settings.sync_interval_minutes as i64) * 60_000;
                    let now = now_ms();
                    if last_run_ms.is_none_or(|prev| now.saturating_sub(prev) >= due_ms)
                        && service.sync_now(false).await.is_ok()
                    {
                        last_run_ms = Some(now_ms());
                    }
                }
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        });
    }

    pub async fn status(&self) -> Result<ExternalUsageStatus> {
        let settings = self.store.external_usage_settings().await?;
        let counts = self.store.external_source_counts().await?;
        let storage = self.store.external_storage_stats().await?;
        let db_last_synced_at_ms = self.store.latest_external_sync_ms().await?;
        let rt = self.state.read().await;
        let syncing = rt.syncing;
        let last_report = rt.last_report.clone();
        let mem_last_completed_at_ms = rt.last_completed_at_ms;
        let cached_probes = rt
            .probe_cache
            .as_ref()
            .filter(|(ts, _)| now_ms().saturating_sub(*ts) < PROBE_CACHE_TTL_MS)
            .map(|(_, list)| list.clone());
        drop(rt);
        // 即使本轮未发现任何文件变化，也以内存中的最新完成时间为准，避免“上次同步”冻结。
        let last_synced_at_ms = db_last_synced_at_ms
            .into_iter()
            .chain(mem_last_completed_at_ms)
            .max();

        let probes = match cached_probes {
            Some(list) => list,
            None => {
                // 单飞探测并核对代际号，避免并发过期时重复扫描或旧探测覆盖刚失效的缓存。
                let _probe_guard = self.probe_lock.lock().await;
                let (rechecked, probe_gen) = {
                    let rt = self.state.read().await;
                    let hit = rt
                        .probe_cache
                        .as_ref()
                        .filter(|(ts, _)| now_ms().saturating_sub(*ts) < PROBE_CACHE_TTL_MS)
                        .map(|(_, list)| list.clone());
                    (hit, rt.probe_generation)
                };
                match rechecked {
                    Some(list) => list,
                    None => {
                        let home = dirs::home_dir();
                        let fresh = tokio::task::spawn_blocking(move || probe_all(home))
                            .await
                            .unwrap_or_default();
                        let mut rt = self.state.write().await;
                        if rt.probe_generation == probe_gen {
                            rt.probe_cache = Some((now_ms(), fresh.clone()));
                        }
                        fresh
                    }
                }
            }
        };

        let mut sources = Vec::with_capacity(SOURCE_DESCRIPTORS.len());
        for desc in SOURCE_DESCRIPTORS {
            let count = counts.iter().find(|c| c.source == desc.id);
            let probe = probes.iter().find(|(id, _, _, _)| *id == desc.id);
            sources.push(ExternalSourceStatus {
                id: desc.id.into(),
                label: desc.label.into(),
                implemented: desc.implemented,
                enabled: settings.enabled_sources.iter().any(|s| s == desc.id),
                detected: probe.is_some_and(|(_, d, _, _)| *d),
                detected_files: probe.map_or(0, |(_, _, n, _)| *n),
                synced_files: count.map_or(0, |c| c.files),
                calls: count.map_or(0, |c| c.calls),
                shadowed_calls: count.map_or(0, |c| c.shadowed_calls),
                root_hint: probe.map_or_else(String::new, |(_, _, _, h)| h.clone()),
            });
        }
        Ok(ExternalUsageStatus {
            settings,
            syncing,
            last_synced_at_ms,
            last_report,
            storage,
            sources,
        })
    }

    /// 触发一次单飞同步。`force = false` 时若总开关关闭则立即返回，零磁盘 IO。
    pub async fn sync_now(&self, force: bool) -> Result<SyncRunReport> {
        let Ok(_lock_guard) = self.sync_lock.try_lock() else {
            return Ok(SyncRunReport {
                busy_skipped: true,
                ..Default::default()
            });
        };
        let settings = self.store.external_usage_settings().await?;
        if !force && !settings.enabled {
            return Ok(SyncRunReport::default());
        }
        let started_at_ms = now_ms();
        let run_id = {
            let mut rt = self.state.write().await;
            rt.next_run_id = rt.next_run_id.wrapping_add(1).max(1);
            let id = rt.next_run_id;
            rt.active_run_id = id;
            rt.syncing = true;
            id
        };
        let mut syncing_guard = SyncingGuard {
            state: Arc::clone(&self.state),
            run_id,
            finished: false,
        };

        let hash_map = self
            .store
            .external_model_hash_map()
            .await
            .unwrap_or_default();
        let pricing_keys: Vec<String> = self
            .store
            .pricing_settings()
            .await
            .map(|p| p.models.keys().cloned().collect())
            .unwrap_or_default();
        let home = dirs::home_dir();
        let mut report = SyncRunReport {
            started_at_ms,
            ..Default::default()
        };

        if let Some(home) = home {
            let local_app = dirs::data_local_dir();
            for desc in SOURCE_DESCRIPTORS {
                if !desc.implemented {
                    continue;
                }
                if !settings.enabled_sources.iter().any(|s| s == desc.id) {
                    continue;
                }
                match adapters::sync_source(
                    &self.store,
                    desc.id,
                    &home,
                    local_app.as_deref(),
                    &hash_map,
                    &pricing_keys,
                )
                .await
                {
                    Ok(stats) => {
                        report.scanned_files += stats.scanned_files;
                        report.inserted += stats.inserted;
                        report.dedup_skipped += stats.dedup_skipped;
                        report.shadowed += stats.shadowed;
                    }
                    Err(error) => {
                        tracing::warn!(source = desc.id, %error, "external usage sync failed");
                        report.errors.push(format!("{}: {error}", desc.label));
                    }
                }
            }
        }
        report.finished_at_ms = now_ms();
        let mut rt = self.state.write().await;
        if rt.active_run_id == run_id {
            rt.syncing = false;
            rt.active_run_id = 0;
        }
        syncing_guard.disarm();
        rt.last_completed_at_ms = Some(report.finished_at_ms);
        rt.last_report = Some(report.clone());
        // 手动同步或开关变更时清空探测缓存并推进代际号，确保下次状态查询反映新安装的工具目录。
        if force {
            rt.probe_cache = None;
            rt.probe_generation = rt.probe_generation.wrapping_add(1);
        }
        Ok(report)
    }
}

fn probe_all(home: Option<PathBuf>) -> Vec<(&'static str, bool, usize, String)> {
    let Some(home) = home else {
        return Vec::new();
    };
    let local_app = dirs::data_local_dir();
    SOURCE_DESCRIPTORS
        .iter()
        .map(|desc| {
            let (detected, count, hint) =
                adapters::probe_source(desc.id, &home, local_app.as_deref());
            (desc.id, detected, count, hint)
        })
        .collect()
}
