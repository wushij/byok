//! Server library root; exposes the application, API, runtime, persistence, and integration layers.
pub mod anthropic;
pub mod api;
pub mod app;
pub mod claude_client;
pub mod codex;
pub mod config;
pub mod control;
pub mod cursor;
pub mod diagnostics;
pub mod error;
pub mod external_usage;
pub mod instance;
pub mod local_app;
pub mod mcp;
pub mod model;
pub mod network;
pub mod plugin;
pub mod provider;
pub mod run;
pub mod search;
pub mod skills;
pub mod store;
pub(crate) mod upstream;
pub mod usage_events;

pub use app::App;
pub use config::Config;
pub use error::{Error, Result};
