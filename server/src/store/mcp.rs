//! MCP 服务器配置与未管理发现项忽略名单的持久化访问。

use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{Error, Result};

use super::{now_ms, Store};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpServerRecord {
    pub id: String,
    pub name: String,
    pub server_config: serde_json::Value,
    pub description: Option<String>,
    pub homepage: Option<String>,
    pub docs: Option<String>,
    pub tags: Vec<String>,
    pub enabled_apps: Vec<String>,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

impl Store {
    pub async fn list_mcp_servers(&self) -> Result<Vec<McpServerRecord>> {
        let rows = sqlx::query(
            "SELECT id, name, server_config, description, homepage, docs, tags, enabled_apps, created_at_ms, updated_at_ms
             FROM mcp_servers
             ORDER BY LOWER(name) ASC, LOWER(id) ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(decode_mcp_row).collect())
    }

    pub async fn get_mcp_server(&self, id: &str) -> Result<Option<McpServerRecord>> {
        let row = sqlx::query(
            "SELECT id, name, server_config, description, homepage, docs, tags, enabled_apps, created_at_ms, updated_at_ms
             FROM mcp_servers
             WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(decode_mcp_row))
    }

    pub async fn upsert_mcp_server(&self, record: &McpServerRecord) -> Result<McpServerRecord> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        let config_json = serde_json::to_string(&record.server_config)?;
        let tags_json = serde_json::to_string(&record.tags)?;
        let apps_json = serde_json::to_string(&record.enabled_apps)?;
        let created_at_ms = if record.created_at_ms > 0 {
            record.created_at_ms
        } else {
            now
        };
        sqlx::query(
            "INSERT INTO mcp_servers (
                id, name, server_config, description, homepage, docs, tags, enabled_apps, created_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                server_config = excluded.server_config,
                description = excluded.description,
                homepage = excluded.homepage,
                docs = excluded.docs,
                tags = excluded.tags,
                enabled_apps = excluded.enabled_apps,
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(&record.id)
        .bind(&record.name)
        .bind(config_json)
        .bind(&record.description)
        .bind(&record.homepage)
        .bind(&record.docs)
        .bind(tags_json)
        .bind(apps_json)
        .bind(created_at_ms)
        .bind(now)
        .execute(&self.pool)
        .await?;
        let mut saved = record.clone();
        saved.created_at_ms = created_at_ms;
        saved.updated_at_ms = now;
        Ok(saved)
    }

    pub async fn set_mcp_server_apps(&self, id: &str, apps: &[String]) -> Result<McpServerRecord> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        let apps_json = serde_json::to_string(apps)?;
        let result =
            sqlx::query("UPDATE mcp_servers SET enabled_apps = ?, updated_at_ms = ? WHERE id = ?")
                .bind(apps_json)
                .bind(now)
                .bind(id)
                .execute(&self.pool)
                .await?;
        if result.rows_affected() == 0 {
            return Err(Error::Config(format!("未找到 MCP 服务器：{id}")));
        }
        drop(_guard);
        self.get_mcp_server(id)
            .await?
            .ok_or_else(|| Error::Config(format!("未找到 MCP 服务器：{id}")))
    }

    pub async fn delete_mcp_server(&self, id: &str) -> Result<bool> {
        let _guard = self.writes.lock().await;
        let result = sqlx::query("DELETE FROM mcp_servers WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_ignored_discoveries(&self, kind: &str) -> Result<Vec<String>> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT item_key FROM extension_ignored_discoveries WHERE kind = ? ORDER BY item_key ASC",
        )
        .bind(kind)
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    pub async fn ignore_discoveries(&self, kind: &str, keys: &[String]) -> Result<()> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        for key in keys {
            let trimmed = key.trim();
            if trimmed.is_empty() {
                continue;
            }
            sqlx::query(
                "INSERT INTO extension_ignored_discoveries(kind, item_key, ignored_at_ms)
                 VALUES (?, ?, ?)
                 ON CONFLICT(kind, item_key) DO UPDATE SET ignored_at_ms = excluded.ignored_at_ms",
            )
            .bind(kind)
            .bind(trimmed)
            .bind(now)
            .execute(&self.pool)
            .await?;
        }
        Ok(())
    }

    pub async fn clear_ignored_discoveries(&self, kind: &str) -> Result<()> {
        let _guard = self.writes.lock().await;
        sqlx::query("DELETE FROM extension_ignored_discoveries WHERE kind = ?")
            .bind(kind)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}

fn decode_mcp_row(row: sqlx::sqlite::SqliteRow) -> McpServerRecord {
    let config_raw: String = row.get("server_config");
    let tags_raw: String = row.get("tags");
    let apps_raw: String = row.get("enabled_apps");
    McpServerRecord {
        id: row.get("id"),
        name: row.get("name"),
        server_config: serde_json::from_str(&config_raw).unwrap_or_else(|_| serde_json::json!({})),
        description: row.get("description"),
        homepage: row.get("homepage"),
        docs: row.get("docs"),
        tags: serde_json::from_str(&tags_raw).unwrap_or_default(),
        enabled_apps: serde_json::from_str(&apps_raw).unwrap_or_default(),
        created_at_ms: row.get("created_at_ms"),
        updated_at_ms: row.get("updated_at_ms"),
    }
}
