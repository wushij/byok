//! Skill 仓库解析、归档下载、安全解压、发现与缓存。

use std::{
    collections::HashMap,
    fs,
    io::{Cursor, Read},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use serde::{Deserialize, Serialize};

use crate::{store::SkillRepoRecord, Error, Result};

use super::sync::{compute_dir_hash, parse_frontmatter, sanitize_install_name};

const MAX_ARCHIVE_BYTES: usize = 64 * 1024 * 1024;
const MAX_INFO_REFS_BYTES: usize = 2 * 1024 * 1024;
const MAX_EXTRACT_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EXTRACT_FILES: usize = 4_000;
const DISCOVERY_CACHE_TTL_MS: i64 = 30 * 60 * 1000;
const DISCOVERY_CACHE_FILENAME: &str = "skill-discovery-cache.json";
const DISCOVERY_SCAN_VERSION: u32 = 1;
const INFO_REFS_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DiscoverableSkill {
    pub key: String,
    pub name: String,
    pub description: Option<String>,
    pub directory: String,
    pub repo_host: String,
    pub repo_owner: String,
    pub repo_name: String,
    pub repo_branch: String,
    pub repo_path: String,
    pub readme_url: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct RepoFailure {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub branch: String,
    pub error: String,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RepoDiscoveryResult {
    pub skills: Vec<DiscoverableSkill>,
    pub failures: Vec<RepoFailure>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CachedRepo {
    #[serde(default)]
    scan_version: u32,
    fetched_at_ms: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit_sha: Option<String>,
    resolved_branch: String,
    skills: Vec<DiscoverableSkill>,
}

/// 仓库目录双层缓存（内存 + 磁盘 JSON）：
/// 锁序严格保持 `disk_lock -> inner`，且绝不跨 `.await` 持锁。
#[derive(Clone)]
pub struct RepoCache {
    cache_path: Option<PathBuf>,
    loaded: Arc<AtomicBool>,
    disk_lock: Arc<Mutex<()>>,
    inner: Arc<Mutex<HashMap<String, CachedRepo>>>,
}

impl Default for RepoCache {
    fn default() -> Self {
        let cache_path = crate::config::managed_data_dir()
            .ok()
            .map(|dir| dir.join(DISCOVERY_CACHE_FILENAME));
        Self::new(cache_path)
    }
}

impl RepoCache {
    pub fn with_path(path: PathBuf) -> Self {
        Self::new(Some(path))
    }

    fn new(cache_path: Option<PathBuf>) -> Self {
        Self {
            cache_path,
            loaded: Arc::new(AtomicBool::new(false)),
            disk_lock: Arc::new(Mutex::new(())),
            inner: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn ensure_loaded(&self) {
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        let _disk_guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        if self.loaded.load(Ordering::Acquire) {
            return;
        }
        if let Some(path) = &self.cache_path {
            if let Ok(raw) = fs::read_to_string(path) {
                match serde_json::from_str::<HashMap<String, CachedRepo>>(&raw) {
                    Ok(entries) => {
                        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                        for (k, entry) in entries {
                            if entry.scan_version == DISCOVERY_SCAN_VERSION {
                                guard.entry(k).or_insert(entry);
                            }
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            path = %path.display(),
                            %error,
                            "ignoring corrupt skill discovery cache"
                        );
                    }
                }
            }
        }
        self.loaded.store(true, Ordering::Release);
    }

    fn persist(&self) {
        let Some(path) = &self.cache_path else {
            return;
        };
        let _disk_guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        let snapshot = self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Ok(bytes) = serde_json::to_vec(&snapshot) {
            if let Err(error) = crate::mcp::io::atomic_write_private(path, &bytes) {
                tracing::warn!(
                    path = %path.display(),
                    %error,
                    "failed to persist skill discovery cache"
                );
            }
        }
    }

    fn get_clone(&self, key: &str) -> Option<CachedRepo> {
        self.ensure_loaded();
        self.inner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    fn store(&self, key: String, entry: CachedRepo) {
        self.ensure_loaded();
        let should_persist = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            // 较早开始、较晚完成的旧请求不得覆盖更新的缓存结果。
            let stale = guard
                .get(&key)
                .is_some_and(|existing| existing.fetched_at_ms > entry.fetched_at_ms);
            if stale {
                false
            } else {
                guard.insert(key, entry);
                true
            }
        };
        if should_persist {
            self.persist();
        }
    }

    pub fn clear(&self) {
        let _disk_guard = self.disk_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clear();
        if let Some(path) = &self.cache_path {
            let _ = fs::remove_file(path);
        }
        self.loaded.store(true, Ordering::Release);
    }
}

/// 解析用户输入的 GitHub / GitLab 仓库地址或 `owner/repo` 简写。
pub fn parse_repo_input(raw: &str, branch_override: Option<&str>) -> Result<SkillRepoRecord> {
    let trimmed = raw.trim().trim_end_matches('/').trim_end_matches(".git");
    if trimmed.is_empty() {
        return Err(Error::Config("仓库地址不能为空".into()));
    }
    let (host, owner, name, parsed_branch) =
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            let parsed =
                url::Url::parse(trimmed).map_err(|_| Error::Config("无效的仓库 URL".into()))?;
            let host = parsed
                .host_str()
                .ok_or_else(|| Error::Config("仓库 URL 缺少主机名".into()))?
                .to_ascii_lowercase();
            let segs: Vec<&str> = parsed
                .path_segments()
                .map(|s| s.filter(|v| !v.is_empty()).collect())
                .unwrap_or_default();
            if segs.len() < 2 {
                return Err(Error::Config("仓库地址需包含 owner/repo 两段".into()));
            }
            let branch = if segs.len() >= 4 && segs[2] == "tree" {
                Some(segs[3..].join("/"))
            } else {
                None
            };
            (host, segs[0].to_owned(), segs[1].to_owned(), branch)
        } else {
            let segs: Vec<&str> = trimmed.split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() != 2 {
                return Err(Error::Config(
                    "请输入 owner/repo 或完整的 GitHub/GitLab URL".into(),
                ));
            }
            (
                "github.com".to_owned(),
                segs[0].to_owned(),
                segs[1].to_owned(),
                None,
            )
        };

    validate_repo_coords(&host, &owner, &name)?;
    let branch = branch_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or(parsed_branch)
        .unwrap_or_else(|| "main".to_owned());
    validate_branch(&branch)?;

    Ok(SkillRepoRecord {
        host,
        owner,
        name,
        branch,
        enabled: true,
        created_at_ms: 0,
    })
}

pub fn validate_repo_coords(host: &str, owner: &str, name: &str) -> Result<()> {
    let valid_host = !host.is_empty()
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'));
    let valid_owner = !owner.is_empty()
        && owner.len() <= 100
        && owner != "."
        && owner != ".."
        && owner
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    let valid_name = !name.is_empty()
        && name.len() <= 100
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
    if !(valid_host && valid_owner && valid_name) {
        return Err(Error::Config("仓库坐标含有非法字符".into()));
    }
    // 复用公网 HTTPS 目标校验，拦截 localhost、内网/回环/CGNAT/保留 IP 仓库地址。
    crate::store::validate_pricing_source_url(&format!("https://{host}/"))?;
    Ok(())
}

pub fn validate_branch(branch: &str) -> Result<()> {
    if branch.is_empty() || branch.len() > 200 {
        return Err(Error::Config("分支名长度非法".into()));
    }
    if branch.starts_with('/')
        || branch.ends_with('/')
        || branch.contains("//")
        || branch.contains("..")
        || branch
            .chars()
            .any(|c| c.is_ascii_control() || " ~^:?*[\\#%".contains(c))
    {
        return Err(Error::Config("分支名含有非法字符".into()));
    }
    Ok(())
}

fn archive_url(repo: &SkillRepoRecord) -> String {
    if repo.host == "github.com" {
        format!(
            "https://github.com/{}/{}/archive/refs/heads/{}.zip",
            repo.owner, repo.name, repo.branch
        )
    } else {
        format!(
            "https://{}/{}/{}/-/archive/{}/{}-{}.zip",
            repo.host, repo.owner, repo.name, repo.branch, repo.name, repo.branch
        )
    }
}

fn readme_url(repo: &SkillRepoRecord, repo_path: &str) -> String {
    if repo.host == "github.com" {
        if repo_path.is_empty() {
            format!("https://github.com/{}/{}", repo.owner, repo.name)
        } else {
            format!(
                "https://github.com/{}/{}/tree/{}/{}",
                repo.owner, repo.name, repo.branch, repo_path
            )
        }
    } else if repo_path.is_empty() {
        format!("https://{}/{}/{}", repo.host, repo.owner, repo.name)
    } else {
        format!(
            "https://{}/{}/{}/-/tree/{}/{}",
            repo.host, repo.owner, repo.name, repo.branch, repo_path
        )
    }
}

/// 下载并解压仓库归档至临时目录，返回临时根目录（调用者负责清理或长期复用）。
pub async fn download_and_extract_repo(
    client: &reqwest::Client,
    repo: &SkillRepoRecord,
    dest_dir: &Path,
) -> Result<PathBuf> {
    let (root, _) = download_and_extract_repo_with_branch(client, repo, dest_dir).await?;
    Ok(root)
}

pub(crate) async fn download_and_extract_repo_with_branch(
    client: &reqwest::Client,
    repo: &SkillRepoRecord,
    dest_dir: &Path,
) -> Result<(PathBuf, String)> {
    validate_repo_coords(&repo.host, &repo.owner, &repo.name)?;
    validate_branch(&repo.branch)?;

    let mut candidates = vec![repo.branch.clone()];
    if repo.host == "github.com" && repo.branch == "main" {
        candidates.push("master".into());
    }

    let mut last_err = None;
    let mut downloaded: Option<(Vec<u8>, String)> = None;
    for candidate_branch in candidates {
        let mut target_repo = repo.clone();
        target_repo.branch = candidate_branch.clone();
        let initial_url = archive_url(&target_repo);
        let resp = send_validated_get(client, &initial_url, Duration::from_secs(45)).await;
        match resp {
            Ok(r) if r.status().is_success() => {
                if r.content_length()
                    .is_some_and(|n| n > MAX_ARCHIVE_BYTES as u64)
                {
                    return Err(Error::Config("仓库归档超过 64 MiB 限制".into()));
                }
                match read_bounded_bytes(r, MAX_ARCHIVE_BYTES, "仓库归档超过 64 MiB 限制").await
                {
                    Ok(buf) => {
                        downloaded = Some((buf, candidate_branch));
                        break;
                    }
                    Err(e) => return Err(e),
                }
            }
            Ok(r) => {
                last_err = Some(format!("HTTP {}", r.status()));
            }
            Err(e) => {
                last_err = Some(e);
            }
        }
    }
    let (archive_bytes, resolved_branch) = downloaded.ok_or_else(|| {
        Error::Provider(format!(
            "下载仓库 {}/{} 失败：{}",
            repo.owner,
            repo.name,
            last_err.unwrap_or_else(|| "未知错误".into())
        ))
    })?;

    let dest_owned = dest_dir.to_path_buf();
    let root = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
        extract_zip_safely(&archive_bytes, &dest_owned)?;
        Ok(strip_single_top_dir(&dest_owned))
    })
    .await
    .map_err(|e| Error::Config(format!("解压仓库归档任务中断：{e}")))??;
    Ok((root, resolved_branch))
}

pub(crate) async fn send_validated_get(
    client: &reqwest::Client,
    initial_url: &str,
    timeout: Duration,
) -> std::result::Result<reqwest::Response, String> {
    let mut current_url = crate::store::validate_public_https_dns(initial_url)
        .await
        .map_err(|e| e.to_string())?;
    let mut hops = 0usize;
    loop {
        let resp = client
            .get(&current_url)
            .header("User-Agent", "BYOK-Desktop")
            .timeout(timeout)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if !resp.status().is_redirection() {
            return Ok(resp);
        }
        if hops >= 5 {
            return Err("仓库下载重定向次数超过上限".to_owned());
        }
        let Some(loc) = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
        else {
            return Err(format!("HTTP {} 缺少 Location 跳转地址", resp.status()));
        };
        let base = url::Url::parse(&current_url).map_err(|_| "当前仓库 URL 非法".to_owned())?;
        let next = base
            .join(loc)
            .map_err(|_| "仓库跳转 Location 非法".to_owned())?;
        current_url = crate::store::validate_public_https_dns(next.as_str())
            .await
            .map_err(|e| format!("拒绝不安全的仓库重定向：{e}"))?;
        hops += 1;
    }
}

pub(crate) async fn read_bounded_bytes(
    resp: reqwest::Response,
    limit: usize,
    limit_err: &'static str,
) -> Result<Vec<u8>> {
    use futures_util::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf = Vec::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk?;
        if buf.len().saturating_add(chunk.len()) > limit {
            return Err(Error::Config(limit_err.into()));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// 通过轻量 `git-upload-pack` `info/refs` 探测仓库目标分支最新 commit SHA（仅数 KB）。
/// 探测失败时返回 `None`，由调用方无缝回退归档下载。
async fn probe_repo_commit(
    client: &reqwest::Client,
    repo: &SkillRepoRecord,
) -> Option<(String, String)> {
    let info_url = format!(
        "https://{}/{}/{}.git/info/refs?service=git-upload-pack",
        repo.host, repo.owner, repo.name
    );
    let resp = send_validated_get(client, &info_url, INFO_REFS_TIMEOUT)
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    if resp
        .content_length()
        .is_some_and(|n| n > MAX_INFO_REFS_BYTES as u64)
    {
        return None;
    }
    let body = read_bounded_bytes(resp, MAX_INFO_REFS_BYTES, "info/refs 响应过大")
        .await
        .ok()?;
    parse_git_refs_pkt_line(&body, &repo.branch, repo.host == "github.com")
}

/// 解析 `git-upload-pack` pkt-line 响应并提取目标分支（及 github `main -> master` 回退）的 40 位 SHA。
fn parse_git_refs_pkt_line(
    body: &[u8],
    branch: &str,
    allow_master_fallback: bool,
) -> Option<(String, String)> {
    let target_ref = format!("refs/heads/{branch}");
    let fallback_ref = (allow_master_fallback && branch == "main").then_some("refs/heads/master");
    let mut main_hit: Option<String> = None;
    let mut fallback_hit: Option<String> = None;

    let mut pos = 0usize;
    while pos + 4 <= body.len() {
        let len_hex = std::str::from_utf8(&body[pos..pos + 4]).ok()?;
        let pkt_len = usize::from_str_radix(len_hex, 16).ok()?;
        pos += 4;
        if pkt_len == 0 {
            continue;
        }
        if pkt_len < 4 {
            break;
        }
        let payload_len = pkt_len - 4;
        let end = pos.checked_add(payload_len)?;
        if end > body.len() {
            break;
        }
        let line = &body[pos..end];
        pos = end;

        // 跳过 `# service=git-upload-pack` 头部注释行。
        if line.starts_with(b"#") {
            continue;
        }
        // 首条 ref 行在 `\0` 后携带服务端 capabilities。
        let before_nul = line.split(|&b| b == 0).next().unwrap_or(line);
        let Ok(text) = std::str::from_utf8(before_nul) else {
            continue;
        };
        let text = text.trim_end_matches(['\r', '\n']);
        let Some((sha, ref_name)) = text.split_once(' ') else {
            continue;
        };
        if sha.len() != 40 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            continue;
        }
        if ref_name == target_ref {
            main_hit = Some(sha.to_ascii_lowercase());
            break;
        }
        if fallback_ref.is_some_and(|fb| ref_name == fb) {
            fallback_hit = Some(sha.to_ascii_lowercase());
        }
    }

    if let Some(sha) = main_hit {
        Some((branch.to_owned(), sha))
    } else {
        fallback_hit.map(|sha| ("master".to_owned(), sha))
    }
}

/// 安全解压 Zip 字节流（防 Zip Slip 路径穿越与 Zip Bomb 体积爆炸）。
pub fn extract_zip_safely(bytes: &[u8], dest_dir: &Path) -> Result<()> {
    fs::create_dir_all(dest_dir)?;
    let reader = Cursor::new(bytes);
    let mut archive = zip::ZipArchive::new(reader)
        .map_err(|e| Error::Config(format!("解析 Zip 归档失败：{e}")))?;
    if archive.len() > MAX_EXTRACT_FILES {
        return Err(Error::Config("归档文件数超过安全上限（4000）".into()));
    }
    let mut total_bytes: u64 = 0;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|e| Error::Config(format!("读取归档条目失败：{e}")))?;
        let raw_name = file.name().to_owned();
        if raw_name.contains('\0') {
            continue;
        }
        let Some(rel) = safe_rel_path(&raw_name) else {
            return Err(Error::Config(format!("归档含非法路径：{raw_name}")));
        };
        let target = dest_dir.join(&rel);
        if file.is_dir() {
            fs::create_dir_all(&target)?;
            continue;
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut out = fs::File::create(&target)?;
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total_bytes += n as u64;
            if total_bytes > MAX_EXTRACT_BYTES {
                return Err(Error::Config("归档解压体积超过 128 MiB 安全上限".into()));
            }
            std::io::Write::write_all(&mut out, &buf[..n])?;
        }
    }
    Ok(())
}

fn safe_rel_path(raw: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            return None;
        }
        let comp = Path::new(seg).components().next()?;
        match comp {
            Component::Normal(v) => out.push(v),
            _ => return None,
        }
    }
    Some(out)
}

fn strip_single_top_dir(dir: &Path) -> PathBuf {
    let Ok(entries) = fs::read_dir(dir) else {
        return dir.to_path_buf();
    };
    let items: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    if items.len() == 1 && items[0].is_dir() {
        items[0].clone()
    } else {
        dir.to_path_buf()
    }
}

/// 扫描解压后的仓库目录，找出所有含 `SKILL.md` 的技能目录。
pub fn scan_repo_skills(root: &Path, repo: &SkillRepoRecord) -> Vec<DiscoverableSkill> {
    let mut out = Vec::new();
    walk_skill_md(root, root, repo, 0, 5, &mut out);
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

fn walk_skill_md(
    root: &Path,
    dir: &Path,
    repo: &SkillRepoRecord,
    depth: usize,
    max_depth: usize,
    out: &mut Vec<DiscoverableSkill>,
) {
    if depth > max_depth || !dir.is_dir() {
        return;
    }
    let skill_md = dir.join("SKILL.md");
    if skill_md.is_file() {
        let rel = dir
            .strip_prefix(root)
            .unwrap_or(Path::new(""))
            .to_string_lossy()
            .replace('\\', "/");
        let dir_name = dir
            .file_name()
            .and_then(|v| v.to_str())
            .and_then(sanitize_install_name)
            .or_else(|| sanitize_install_name(&repo.name))
            .unwrap_or_else(|| "skill".into());
        let (parsed_name, description) = fs::read_to_string(&skill_md)
            .ok()
            .map(|t| parse_frontmatter(&t))
            .unwrap_or((None, None));
        let name = parsed_name
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| dir_name.clone());
        let key = format!("{}/{}/{}:{}", repo.host, repo.owner, repo.name, rel);
        out.push(DiscoverableSkill {
            key,
            name,
            description,
            directory: dir_name,
            repo_host: repo.host.clone(),
            repo_owner: repo.owner.clone(),
            repo_name: repo.name.clone(),
            repo_branch: repo.branch.clone(),
            readme_url: Some(readme_url(repo, &rel)),
            repo_path: rel,
        });
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name_s = name.to_string_lossy();
        if matches!(
            name_s.as_ref(),
            ".git" | "node_modules" | "target" | "dist" | "build"
        ) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            walk_skill_md(root, &path, repo, depth + 1, max_depth, out);
        }
    }
}

/// 发现一个仓库内的所有可安装 Skills（磁盘持久化 30 分钟缓存 + 轻量 `info/refs` SHA 跳过下载）。
pub async fn discover_repo(
    cache: &RepoCache,
    client: &reqwest::Client,
    repo: &SkillRepoRecord,
    force_refresh: bool,
) -> Result<Vec<DiscoverableSkill>> {
    validate_repo_coords(&repo.host, &repo.owner, &repo.name)?;
    validate_branch(&repo.branch)?;

    let key = format!("{}/{}/{}:{}", repo.host, repo.owner, repo.name, repo.branch);
    let now = crate::store::now_ms();
    let cached = cache.get_clone(&key);

    if !force_refresh {
        if let Some(entry) = &cached {
            if now.saturating_sub(entry.fetched_at_ms) < DISCOVERY_CACHE_TTL_MS {
                return Ok(entry.skills.clone());
            }
        }
    }

    // 过期或强制刷新时先做轻量 commit SHA 探测；提交未变则直接复用本地缓存，零下载整仓 zip。
    let probed = probe_repo_commit(client, repo).await;
    if let (Some((probed_branch, probed_sha)), Some(entry)) = (&probed, &cached) {
        if entry.commit_sha.as_deref() == Some(probed_sha.as_str())
            && entry.resolved_branch == *probed_branch
        {
            let refreshed = CachedRepo {
                scan_version: DISCOVERY_SCAN_VERSION,
                fetched_at_ms: now,
                commit_sha: Some(probed_sha.clone()),
                resolved_branch: probed_branch.clone(),
                skills: entry.skills.clone(),
            };
            cache.store(key, refreshed);
            return Ok(entry.skills.clone());
        }
    }

    let tmp = tempfile::tempdir()?;
    let download_repo = if let Some((probed_branch, _)) = &probed {
        let mut r = repo.clone();
        r.branch = probed_branch.clone();
        r
    } else {
        repo.clone()
    };
    let (root, resolved_branch) =
        download_and_extract_repo_with_branch(client, &download_repo, tmp.path()).await?;
    let mut scan_repo = repo.clone();
    scan_repo.branch = resolved_branch.clone();
    let skills = scan_repo_skills(&root, &scan_repo);
    let bound_sha = probed.and_then(|(b, sha)| (b == resolved_branch).then_some(sha));
    cache.store(
        key,
        CachedRepo {
            scan_version: DISCOVERY_SCAN_VERSION,
            fetched_at_ms: now,
            commit_sha: bound_sha,
            resolved_branch,
            skills: skills.clone(),
        },
    );
    Ok(skills)
}

/// 计算仓库中某个子目录对应的哈希，便于检查更新。
pub fn compute_repo_skill_hash(repo_root: &Path, repo_path: &str) -> Result<(PathBuf, String)> {
    let target = if repo_path.trim().is_empty() {
        repo_root.to_path_buf()
    } else {
        let mut p = repo_root.to_path_buf();
        for seg in repo_path.split(['/', '\\']) {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." || seg.contains(':') {
                return Err(Error::Config("仓库子路径含非法段".into()));
            }
            p.push(seg);
        }
        p
    };
    if !target.is_dir() {
        return Err(Error::Config("仓库中未找到对应 Skill 目录".into()));
    }
    let hash = compute_dir_hash(&target)?;
    Ok((target, hash))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pkt(payload: &[u8]) -> Vec<u8> {
        let total = payload.len() + 4;
        let mut out = format!("{total:04x}").into_bytes();
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn parses_git_refs_pkt_line_with_caps_and_master_fallback() {
        let sha_main = "0123456789abcdef0123456789abcdef01234567";
        let sha_master = "fedcba9876543210fedcba9876543210fedcba98";

        let mut body = Vec::new();
        body.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
        body.extend_from_slice(b"0000");
        body.extend_from_slice(&pkt(format!(
            "{sha_main} refs/heads/main\0multi_ack thin-pack\n"
        )
        .as_bytes()));
        body.extend_from_slice(b"0000");
        assert_eq!(
            parse_git_refs_pkt_line(&body, "main", true),
            Some(("main".into(), sha_main.into()))
        );

        let mut body_master = Vec::new();
        body_master.extend_from_slice(&pkt(b"# service=git-upload-pack\n"));
        body_master.extend_from_slice(b"0000");
        body_master.extend_from_slice(&pkt(format!("{sha_master} refs/heads/master\n").as_bytes()));
        assert_eq!(
            parse_git_refs_pkt_line(&body_master, "main", true),
            Some(("master".into(), sha_master.into()))
        );
        assert_eq!(parse_git_refs_pkt_line(&body_master, "main", false), None);

        // 截断或非法响应应安全返回 None。
        assert_eq!(parse_git_refs_pkt_line(b"zzzzinvalid", "main", true), None);
        assert_eq!(parse_git_refs_pkt_line(b"00ffshort", "main", true), None);
    }

    #[test]
    fn repo_cache_persists_to_disk_ignores_corrupt_and_rejects_stale_writes() {
        let dir = tempfile::tempdir().unwrap();
        let cache_file = dir.path().join("skill-discovery-cache.json");

        // 损坏 JSON 自动忽略不崩。
        fs::write(&cache_file, "{bad json").unwrap();
        let cache = RepoCache::with_path(cache_file.clone());
        assert!(cache.get_clone("github.com/a/b:main").is_none());

        let newer = CachedRepo {
            scan_version: DISCOVERY_SCAN_VERSION,
            fetched_at_ms: 2_000,
            commit_sha: Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
            resolved_branch: "main".into(),
            skills: vec![DiscoverableSkill {
                key: "k1".into(),
                name: "demo".into(),
                description: Some("desc".into()),
                directory: "demo".into(),
                repo_host: "github.com".into(),
                repo_owner: "a".into(),
                repo_name: "b".into(),
                repo_branch: "main".into(),
                repo_path: "demo".into(),
                readme_url: None,
            }],
        };
        cache.store("github.com/a/b:main".into(), newer);

        // 较早时间戳的旧写入不得覆盖较新缓存。
        let older = CachedRepo {
            scan_version: DISCOVERY_SCAN_VERSION,
            fetched_at_ms: 1_000,
            commit_sha: Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into()),
            resolved_branch: "main".into(),
            skills: Vec::new(),
        };
        cache.store("github.com/a/b:main".into(), older);

        // 新实例模拟重启后直接命中磁盘缓存。
        let reloaded = RepoCache::with_path(cache_file);
        let hit = reloaded.get_clone("github.com/a/b:main").unwrap();
        assert_eq!(hit.fetched_at_ms, 2_000);
        assert_eq!(hit.skills.len(), 1);
        assert_eq!(hit.skills[0].name, "demo");
    }
}
