//! skills.sh 公共目录搜索适配器：轻量 JSON 检索 + 5 分钟有界内存缓存 + 严格来源校验。

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use crate::{Error, Result};

use super::repo::{read_bounded_bytes, send_validated_get, validate_repo_coords};

const SKILLS_SH_API: &str = "https://skills.sh/api/search";
const SKILLS_SH_TIMEOUT: Duration = Duration::from_secs(10);
const SKILLS_SH_MAX_BYTES: usize = 2 * 1024 * 1024;
const SKILLS_SH_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
const SKILLS_SH_CACHE_MAX_ENTRIES: usize = 64;

#[derive(Debug, Deserialize)]
struct ApiResponse {
    #[serde(default)]
    query: String,
    #[serde(default)]
    skills: Vec<ApiSkillItem>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApiSkillItem {
    id: String,
    source: String,
    skill_id: String,
    name: String,
    #[serde(default)]
    installs: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillsShItem {
    pub key: String,
    pub name: String,
    pub directory: String,
    pub repo_host: String,
    pub repo_owner: String,
    pub repo_name: String,
    pub repo_branch: String,
    pub installs: u64,
    pub readme_url: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillsShSearchResult {
    pub query: String,
    pub skills: Vec<SkillsShItem>,
}

#[derive(Clone, Debug)]
struct CachedSearch {
    fetched_at: Instant,
    result: SkillsShSearchResult,
}

#[derive(Clone, Default)]
pub struct SkillsShCache {
    inner: Arc<Mutex<HashMap<String, CachedSearch>>>,
}

impl SkillsShCache {
    fn get(&self, key: &str) -> Option<SkillsShSearchResult> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .get(key)
            .filter(|entry| entry.fetched_at.elapsed() < SKILLS_SH_CACHE_TTL)
            .map(|entry| entry.result.clone())
    }

    fn insert(&self, key: String, result: SkillsShSearchResult) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, entry| entry.fetched_at.elapsed() < SKILLS_SH_CACHE_TTL);
        if guard.len() >= SKILLS_SH_CACHE_MAX_ENTRIES {
            // 达到上限时优先淘汰最早拉取的条目，控制内存占用恒定。
            if let Some(oldest_key) = guard
                .iter()
                .min_by_key(|(_, entry)| entry.fetched_at)
                .map(|(k, _)| k.clone())
            {
                guard.remove(&oldest_key);
            }
        }
        guard.insert(
            key,
            CachedSearch {
                fetched_at: Instant::now(),
                result,
            },
        );
    }
}

/// 解析 `skills.sh` 原始 JSON 响应，仅保留合法 GitHub `owner/repo` 来源并按安装量降序排列。
pub fn parse_skills_sh_response(body: &[u8]) -> Result<SkillsShSearchResult> {
    let parsed: ApiResponse = serde_json::from_slice(body)
        .map_err(|e| Error::Provider(format!("解析 skills.sh 响应失败：{e}")))?;
    let mut skills: Vec<SkillsShItem> = parsed
        .skills
        .into_iter()
        .filter_map(|item| {
            let (owner, repo) = item.source.split_once('/')?;
            if repo.contains('/') {
                return None;
            }
            if validate_repo_coords("github.com", owner, repo).is_err() {
                return None;
            }
            let dir = item.skill_id.trim();
            if dir.is_empty()
                || dir.contains('/')
                || dir.contains('\\')
                || dir == "."
                || dir == ".."
            {
                return None;
            }
            Some(SkillsShItem {
                key: item.id,
                name: item.name,
                directory: dir.to_owned(),
                repo_host: "github.com".to_owned(),
                repo_owner: owner.to_owned(),
                repo_name: repo.to_owned(),
                repo_branch: "main".to_owned(),
                installs: item.installs,
                readme_url: format!("https://github.com/{owner}/{repo}"),
            })
        })
        .collect();
    skills.sort_by(|a, b| {
        b.installs
            .cmp(&a.installs)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(SkillsShSearchResult {
        query: parsed.query,
        skills,
    })
}

/// 执行 `skills.sh` 检索（空关键词返回空结果；命中 5 分钟缓存时零网络请求）。
pub async fn search_skills_sh(
    cache: &SkillsShCache,
    client: &reqwest::Client,
    query: &str,
    limit: usize,
) -> Result<SkillsShSearchResult> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(SkillsShSearchResult {
            query: String::new(),
            skills: Vec::new(),
        });
    }
    let clamped = limit.clamp(1, 100);
    let cache_key = format!("{}::{clamped}", trimmed.to_lowercase());
    if let Some(hit) = cache.get(&cache_key) {
        return Ok(hit);
    }

    let url = url::Url::parse_with_params(
        SKILLS_SH_API,
        &[("q", trimmed), ("limit", &clamped.to_string())],
    )
    .map_err(|e| Error::Config(format!("构建 skills.sh 搜索地址失败：{e}")))?;

    let resp = send_validated_get(client, url.as_str(), SKILLS_SH_TIMEOUT)
        .await
        .map_err(|e| Error::Provider(format!("请求 skills.sh 搜索接口失败：{e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Provider(format!(
            "skills.sh 搜索接口返回 HTTP {}",
            resp.status()
        )));
    }
    if resp
        .content_length()
        .is_some_and(|n| n > SKILLS_SH_MAX_BYTES as u64)
    {
        return Err(Error::Config("skills.sh 搜索响应超过 2 MiB 限制".into()));
    }
    let body = read_bounded_bytes(
        resp,
        SKILLS_SH_MAX_BYTES,
        "skills.sh 搜索响应超过 2 MiB 限制",
    )
    .await?;
    let result = parse_skills_sh_response(&body)?;
    cache.insert(cache_key, result.clone());
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_skills_sh_filters_non_github_and_sorts_by_installs() {
        let raw = br#"{
            "query": "react",
            "skills": [
                {"id": "a", "source": "open.feishu.cn", "skillId": "lark-event", "name": "lark-event", "installs": 9999999},
                {"id": "b", "source": "owner/a/b", "skillId": "bad-repo", "name": "bad-repo", "installs": 500000},
                {"id": "c", "source": "vercel-labs/agent-skills", "skillId": "../evil", "name": "evil", "installs": 500000},
                {"id": "d", "source": "example/low", "skillId": "low-skill", "name": "low-skill", "installs": 120},
                {"id": "e", "source": "vercel-labs/agent-skills", "skillId": "vercel-react-best-practices", "name": "vercel-react-best-practices", "installs": 1031080}
            ]
        }"#;
        let parsed = parse_skills_sh_response(raw).unwrap();
        assert_eq!(parsed.query, "react");
        assert_eq!(parsed.skills.len(), 2);
        assert_eq!(parsed.skills[0].name, "vercel-react-best-practices");
        assert_eq!(parsed.skills[0].installs, 1_031_080);
        assert_eq!(
            parsed.skills[0].readme_url,
            "https://github.com/vercel-labs/agent-skills"
        );
        assert_eq!(parsed.skills[1].name, "low-skill");
    }

    #[test]
    fn skills_sh_cache_returns_hit_and_caps_entries() {
        let cache = SkillsShCache::default();
        for i in 0..70 {
            cache.insert(
                format!("q{i}::40"),
                SkillsShSearchResult {
                    query: format!("q{i}"),
                    skills: Vec::new(),
                },
            );
        }
        assert!(cache.inner.lock().unwrap().len() <= SKILLS_SH_CACHE_MAX_ENTRIES);
        assert!(cache.get("q69::40").is_some());
    }
}
