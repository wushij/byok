//! Implements control API routing and shared state.
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::{
    external_usage::ExternalUsageService,
    local_app::CursorHarness,
    mcp::McpService,
    model::{CursorRunTraceSummary, LlmCallRequest, LlmCallResponseChunk, LlmCallSummary},
    plugin::{PluginRegistry, PluginRuntime},
    provider::Provider,
    skills::SkillsService,
    store::Store,
    Result,
};

mod calls;
mod models;
mod plugins;
mod settings;

pub use models::{DiscoveredModels, ModelConnectivityResult, ModelDiscoveryInput};

#[derive(Clone)]
pub struct ControlService {
    pub(super) store: Store,
    cursor_harness: CursorHarness,
    external_usage: ExternalUsageService,
    mcp: McpService,
    skills: SkillsService,
    provider: Arc<dyn Provider>,
    plugin_runtime: PluginRuntime,
    plugins: PluginRegistry,
    pub(super) clients: crate::network::NetworkClients,
    model_tests: ModelTests,
}

/// 正在跑的连通性测试：`test_id` → 取消令牌。
type ModelTests = Arc<Mutex<BTreeMap<String, CancellationToken>>>;

#[derive(Clone, Debug, Serialize)]
pub struct CallDetail {
    pub call: CallSummary,
    pub request: Option<LlmCallRequest>,
    pub response_chunks: Vec<LlmCallResponseChunk>,
    pub cursor_trace: Option<CursorTraceDetail>,
    /// 正文被闸门截断过：只回了一部分，剩下的没取。
    pub truncated: bool,
    /// 这个 run 触发过上下文压缩时的记录：压掉多少条、摘要多长、归档在哪。
    pub compaction: Option<crate::store::CompactionEvent>,
}

#[derive(Clone, Debug, Serialize)]
pub struct CallSummary {
    #[serde(flatten)]
    pub call: LlmCallSummary,
    pub call_kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_token_semantics: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pricing_tier: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cache_write_1h_tokens: Option<i64>,
}

impl CallSummary {
    pub fn plain(call: LlmCallSummary, call_kind: &'static str) -> Self {
        Self {
            call,
            call_kind,
            pricing_model: None,
            input_token_semantics: None,
            service_tier: None,
            pricing_tier: None,
            cache_write_1h_tokens: None,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct CursorTraceDetail {
    pub trace: CursorRunTraceSummary,
    pub artifacts: Vec<CursorTraceArtifactDetail>,
    /// 与 `CallDetail::truncated` 同义，给只读这一块的调用方。
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct CursorTraceArtifactDetail {
    pub seq: i64,
    pub artifact_type: String,
    pub source: String,
    pub metadata: serde_json::Value,
    pub created_at_ms: i64,
    pub byte_count: usize,
    pub encoding: &'static str,
    pub data: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
pub struct ObservabilitySettings {
    pub detailed: bool,
}

impl ControlService {
    pub fn new(
        store: Store,
        provider: Arc<dyn Provider>,
        plugin_runtime: PluginRuntime,
        plugins: PluginRegistry,
        clients: crate::network::NetworkClients,
    ) -> Result<Self> {
        Ok(Self {
            cursor_harness: CursorHarness::new(store.clone())?,
            external_usage: ExternalUsageService::new(store.clone()),
            mcp: McpService::new(store.clone()),
            skills: SkillsService::new(store.clone(), clients.clone()),
            store,
            provider,
            plugin_runtime,
            plugins,
            clients,
            model_tests: ModelTests::default(),
        })
    }

    pub fn cursor_harness(&self) -> &CursorHarness {
        &self.cursor_harness
    }

    pub fn external_usage(&self) -> &ExternalUsageService {
        &self.external_usage
    }

    pub fn mcp(&self) -> &McpService {
        &self.mcp
    }

    pub fn skills(&self) -> &SkillsService {
        &self.skills
    }
}
