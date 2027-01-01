//! 已安装 Skills 与 Skill 仓库的持久化访问。

use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::{Error, Result};

use super::{now_ms, Store};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillRecord {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub directory: String,
    pub repo_host: Option<String>,
    pub repo_owner: Option<String>,
    pub repo_name: Option<String>,
    pub repo_branch: Option<String>,
    pub repo_path: Option<String>,
    pub readme_url: Option<String>,
    pub content_hash: Option<String>,
    pub enabled_apps: Vec<String>,
    pub installed_at_ms: i64,
    pub updated_at_ms: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SkillRepoRecord {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub branch: String,
    pub enabled: bool,
    pub created_at_ms: i64,
}

impl Store {
    pub async fn list_skills(&self) -> Result<Vec<SkillRecord>> {
        let rows = sqlx::query(
            "SELECT id, name, description, directory, repo_host, repo_owner, repo_name, repo_branch, repo_path,
                    readme_url, content_hash, enabled_apps, installed_at_ms, updated_at_ms
             FROM skills
             ORDER BY LOWER(name) ASC, LOWER(directory) ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows.into_iter().map(decode_skill_row).collect())
    }

    pub async fn get_skill(&self, id: &str) -> Result<Option<SkillRecord>> {
        let row = sqlx::query(
            "SELECT id, name, description, directory, repo_host, repo_owner, repo_name, repo_branch, repo_path,
                    readme_url, content_hash, enabled_apps, installed_at_ms, updated_at_ms
             FROM skills
             WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(decode_skill_row))
    }

    pub async fn get_skill_by_directory(&self, directory: &str) -> Result<Option<SkillRecord>> {
        let row = sqlx::query(
            "SELECT id, name, description, directory, repo_host, repo_owner, repo_name, repo_branch, repo_path,
                    readme_url, content_hash, enabled_apps, installed_at_ms, updated_at_ms
             FROM skills
             WHERE directory = ?",
        )
        .bind(directory)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(decode_skill_row))
    }

    pub async fn upsert_skill(&self, record: &SkillRecord) -> Result<SkillRecord> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        let apps_json = serde_json::to_string(&record.enabled_apps)?;
        let installed_at_ms = if record.installed_at_ms > 0 {
            record.installed_at_ms
        } else {
            now
        };
        sqlx::query(
            "INSERT INTO skills (
                id, name, description, directory, repo_host, repo_owner, repo_name, repo_branch, repo_path,
                readme_url, content_hash, enabled_apps, installed_at_ms, updated_at_ms
             ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
             ON CONFLICT(id) DO UPDATE SET
                name = excluded.name,
                description = excluded.description,
                directory = excluded.directory,
                repo_host = excluded.repo_host,
                repo_owner = excluded.repo_owner,
                repo_name = excluded.repo_name,
                repo_branch = excluded.repo_branch,
                repo_path = excluded.repo_path,
                readme_url = excluded.readme_url,
                content_hash = excluded.content_hash,
                enabled_apps = excluded.enabled_apps,
                updated_at_ms = excluded.updated_at_ms",
        )
        .bind(&record.id)
        .bind(&record.name)
        .bind(&record.description)
        .bind(&record.directory)
        .bind(&record.repo_host)
        .bind(&record.repo_owner)
        .bind(&record.repo_name)
        .bind(&record.repo_branch)
        .bind(&record.repo_path)
        .bind(&record.readme_url)
        .bind(&record.content_hash)
        .bind(apps_json)
        .bind(installed_at_ms)
        .bind(now)
        .execute(&self.pool)
        .await?;
        let mut saved = record.clone();
        saved.installed_at_ms = installed_at_ms;
        saved.updated_at_ms = now;
        Ok(saved)
    }

    pub async fn set_skill_apps(&self, id: &str, apps: &[String]) -> Result<SkillRecord> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        let apps_json = serde_json::to_string(apps)?;
        let result =
            sqlx::query("UPDATE skills SET enabled_apps = ?, updated_at_ms = ? WHERE id = ?")
                .bind(apps_json)
                .bind(now)
                .bind(id)
                .execute(&self.pool)
                .await?;
        if result.rows_affected() == 0 {
            return Err(Error::Config(format!("未找到 Skill：{id}")));
        }
        drop(_guard);
        self.get_skill(id)
            .await?
            .ok_or_else(|| Error::Config(format!("未找到 Skill：{id}")))
    }

    pub async fn delete_skill(&self, id: &str) -> Result<bool> {
        let _guard = self.writes.lock().await;
        let result = sqlx::query("DELETE FROM skills WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn list_skill_repos(&self) -> Result<Vec<SkillRepoRecord>> {
        let rows = sqlx::query(
            "SELECT host, owner, name, branch, enabled, created_at_ms
             FROM skill_repos
             ORDER BY LOWER(owner) ASC, LOWER(name) ASC",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows
            .into_iter()
            .map(|row| SkillRepoRecord {
                host: row.get("host"),
                owner: row.get("owner"),
                name: row.get("name"),
                branch: row.get("branch"),
                enabled: row.get::<i64, _>("enabled") != 0,
                created_at_ms: row.get("created_at_ms"),
            })
            .collect())
    }

    pub async fn upsert_skill_repo(&self, repo: &SkillRepoRecord) -> Result<SkillRepoRecord> {
        let _guard = self.writes.lock().await;
        let now = now_ms();
        let created_at_ms = if repo.created_at_ms > 0 {
            repo.created_at_ms
        } else {
            now
        };
        sqlx::query(
            "INSERT INTO skill_repos(host, owner, name, branch, enabled, created_at_ms)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(host, owner, name) DO UPDATE SET
                branch = excluded.branch,
                enabled = excluded.enabled",
        )
        .bind(&repo.host)
        .bind(&repo.owner)
        .bind(&repo.name)
        .bind(&repo.branch)
        .bind(i64::from(repo.enabled))
        .bind(created_at_ms)
        .execute(&self.pool)
        .await?;
        let mut saved = repo.clone();
        saved.created_at_ms = created_at_ms;
        Ok(saved)
    }

    pub async fn delete_skill_repo(&self, host: &str, owner: &str, name: &str) -> Result<bool> {
        let _guard = self.writes.lock().await;
        let result =
            sqlx::query("DELETE FROM skill_repos WHERE host = ? AND owner = ? AND name = ?")
                .bind(host)
                .bind(owner)
                .bind(name)
                .execute(&self.pool)
                .await?;
        Ok(result.rows_affected() > 0)
    }
}

fn decode_skill_row(row: sqlx::sqlite::SqliteRow) -> SkillRecord {
    let apps_raw: String = row.get("enabled_apps");
    SkillRecord {
        id: row.get("id"),
        name: row.get("name"),
        description: row.get("description"),
        directory: row.get("directory"),
        repo_host: row.get("repo_host"),
        repo_owner: row.get("repo_owner"),
        repo_name: row.get("repo_name"),
        repo_branch: row.get("repo_branch"),
        repo_path: row.get("repo_path"),
        readme_url: row.get("readme_url"),
        content_hash: row.get("content_hash"),
        enabled_apps: serde_json::from_str(&apps_raw).unwrap_or_default(),
        installed_at_ms: row.get("installed_at_ms"),
        updated_at_ms: row.get("updated_at_ms"),
    }
}
