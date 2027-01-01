//! 代际号无锁读缓存（参考 CC Switch `database/read_cache.rs`）。
//!
//! - 读取热路径（如 `pricing_settings`、`external_usage_settings`）命中时零 SQLite IO 与零写锁等待；
//! - IO 加载前先快照 `generation`，写回前再次核对 `generation`，杜绝并发写入后把旧值贴上新版本；
//! - 仅缓存成功结果，绝不缓存错误。

use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicU64, Ordering},
        RwLock,
    },
};

use crate::Result;

const MAX_CACHE_ENTRIES: usize = 512;

pub(crate) struct ReadCache<V> {
    generation: AtomicU64,
    values: RwLock<HashMap<String, (u64, V)>>,
}

impl<V> Default for ReadCache<V> {
    fn default() -> Self {
        Self {
            generation: AtomicU64::new(0),
            values: RwLock::new(HashMap::new()),
        }
    }
}

impl<V: Clone> ReadCache<V> {
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }

    pub(crate) fn get(&self, key: &str) -> Option<V> {
        let generation = self.generation.load(Ordering::Acquire);
        let values = self.values.read().ok()?;
        values
            .get(key)
            .filter(|(version, _)| *version == generation)
            .map(|(_, value)| value.clone())
    }

    pub(crate) async fn get_or_load_async<F, Fut>(&self, key: &str, load: F) -> Result<V>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<V>>,
    {
        if let Some(value) = self.get(key) {
            return Ok(value);
        }
        // 在发起 IO 前先打版本戳，且全程不持有缓存锁。
        let generation = self.generation.load(Ordering::Acquire);
        let value = load().await?;
        if generation == self.generation.load(Ordering::Acquire) {
            let mut values = self.values.write().unwrap_or_else(|e| e.into_inner());
            // 拿写锁后必须二次核对代际号：否则并发失效窗口内会用旧代际 retain 误删新写入的缓存项。
            if generation != self.generation.load(Ordering::Acquire) {
                return Ok(value);
            }
            values.retain(|_, (version, _)| *version == generation);
            if values.len() >= MAX_CACHE_ENTRIES {
                values.clear();
            }
            values.insert(key.to_owned(), (generation, value.clone()));
        }
        Ok(value)
    }
}

/// `Store` 级轻量设置读缓存集合。
#[derive(Default)]
pub(crate) struct SettingsReadCache {
    pub(crate) pricing: ReadCache<super::TokenPricingSettings>,
    pub(crate) external_usage: ReadCache<super::ExternalUsageSettings>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn invalidation_during_load_cannot_publish_stale_values() {
        let cache = ReadCache::<String>::default();
        let first = cache
            .get_or_load_async("k", || async {
                cache.invalidate();
                Ok("stale".to_owned())
            })
            .await
            .unwrap();
        assert_eq!(first, "stale");
        assert!(cache.get("k").is_none());

        let second = cache
            .get_or_load_async("k", || async { Ok("fresh".to_owned()) })
            .await
            .unwrap();
        assert_eq!(second, "fresh");
        assert_eq!(cache.get("k").as_deref(), Some("fresh"));
    }
}
