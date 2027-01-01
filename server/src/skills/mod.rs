//! Skills 管理域：SSOT 托管目录、跨工具 symlink/junction 同步、本机发现与导入、仓库浏览与更新。

pub mod repo;
pub mod skills_sh;
pub mod sync;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, Serialize};

use crate::{
    mcp::targets::{self, list_tool_statuses, user_home_dir, ToolTargetStatus, TOOL_TARGETS},
    store::{SkillRecord, SkillRepoRecord, Store},
    Error, Result,
};

use self::{
    repo::{
        compute_repo_skill_hash, discover_repo, download_and_extract_repo,
        download_and_extract_repo_with_branch, parse_repo_input, scan_repo_skills, RepoCache,
        RepoDiscoveryResult, RepoFailure,
    },
    skills_sh::{search_skills_sh, SkillsShCache, SkillsShSearchResult},
    sync::{
        compute_dir_hash, copy_dir_recursive, diff_skill_dirs, is_symlink, parse_skill_metadata,
        paths_alias, remove_skill_entry, replace_dir_safely, require_valid_directory,
        sanitize_install_name, ssot_skills_dir, sync_skill_dir,
    },
};

const IGNORED_KIND_SKILL: &str = "skill";

#[derive(Clone, Debug, Serialize)]
pub struct SkillView {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub directory: String,
    pub source_kind: String, // "local" | "repo"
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

#[derive(Clone, Debug, Serialize)]
pub struct SkillConflictDetail {
    pub app_id: String,
    pub app_label: String,
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct DiscoveredSkillItem {
    pub directory: String,
    pub name: String,
    pub description: Option<String>,
    /// 独立 skills 目录中实际存在该 Skill 的工具 ID。
    pub sources: Vec<String>,
    /// 通过共享目录 `~/.agents/skills` 生效的已检测工具 ID（独立目录未单独放置副本）。
    pub shared_sources: Vec<String>,
    /// `~/.agents/skills` 中是否存在该 Skill 副本。
    pub has_shared_copy: bool,
    /// 差异比对与「用主副本覆盖」所依据的基准来源 ID（`"ssot"` / 工具 ID / `"agents_shared"`）。
    pub baseline_source: Option<String>,
    /// 基准来源的可读名称。
    pub baseline_label: Option<String>,
    /// 忽略 `*.bak*` 等临时备份文件后，各工具目录之间存在实质内容差异的文件清单。
    pub conflicts: Vec<SkillConflictDetail>,
    pub sample_path: String,
    pub already_managed: bool,
    pub ignored: bool,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ImportConflictPolicy {
    /// 保留目标工具原有文件，仅将其纳入数据库管理（默认，避免因差异拒导或覆盖用户改动）。
    #[default]
    Preserve,
    /// 用 SSOT 主副本覆盖冲突的工具目录（不带 `.bak*` 垃圾文件）。
    Overwrite,
    /// 跳过存在实质内容差异的工具，并在报告中按实际工具名称列出。
    Skip,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillsOverview {
    pub skills: Vec<SkillView>,
    pub tools: Vec<ToolTargetStatus>,
    pub repos: Vec<SkillRepoRecord>,
    pub ssot_dir: String,
    pub shared_skills_dir: Option<String>,
    /// 存在于 `~/.agents/skills` 中的有效 Skill 目录名列表，供前端矩阵标识共享生效状态。
    pub shared_skill_dirs: Vec<String>,
    pub unmanaged_count: usize,
    pub ignored_count: usize,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CreateLocalSkillInput {
    pub directory: String,
    pub name: Option<String>,
    pub description: Option<String>,
    pub content: Option<String>,
    #[serde(default)]
    pub enabled_apps: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportLocalPathInput {
    pub path: String,
    #[serde(default)]
    pub enabled_apps: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ImportZipSkillInput {
    pub filename: String,
    pub base64: String,
    #[serde(default)]
    pub enabled_apps: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportZipResult {
    pub installed: Vec<SkillView>,
    pub skipped: Vec<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct InstallRepoSkillInput {
    pub host: String,
    pub owner: String,
    pub name: String,
    pub branch: String,
    #[serde(default)]
    pub repo_path: String,
    pub directory: String,
    #[serde(default)]
    pub enabled_apps: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct SkillUpdateCheckItem {
    pub id: String,
    pub name: String,
    pub directory: String,
    pub has_update: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BulkToggleSkillResult {
    pub updated: usize,
    pub failed: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ImportSkillResult {
    pub imported: usize,
    pub merged: usize,
    pub skipped: Vec<String>,
}

#[derive(Clone)]
pub struct SkillsService {
    store: Store,
    #[allow(dead_code)]
    clients: crate::network::NetworkClients,
    repo_cache: RepoCache,
    skills_sh_cache: SkillsShCache,
}

impl SkillsService {
    /// 构建仅用于拉取 GitHub / GitLab Skill 归档包与 skills.sh API 的 HTTP 客户端：
    /// 复用 BYOK 的系统/自定义代理配置，禁用自动跳转改由下载逻辑逐跳校验公网 HTTPS 与 DNS 解析，
    /// 既支持 `github.com` → `codeload.github.com`，又防止 302 跳转至内网或本机控制面。
    async fn repo_http_client(&self) -> Result<reqwest::Client> {
        crate::network::client_builder(&self.store)
            .await?
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| Error::Provider(format!("构建仓库下载客户端失败：{e}")))
    }
    pub fn new(store: Store, clients: crate::network::NetworkClients) -> Self {
        Self {
            store,
            clients,
            repo_cache: RepoCache::default(),
            skills_sh_cache: SkillsShCache::default(),
        }
    }

    pub async fn overview(&self) -> Result<SkillsOverview> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let ssot = ssot_skills_dir()?;
        let records = self.store.list_skills().await?;
        let discovered = self.discover_local_with_home(&home, &records).await?;
        let unmanaged_count = discovered
            .iter()
            .filter(|d| !d.already_managed && !d.ignored)
            .count();
        let ignored_count = discovered.iter().filter(|d| d.ignored).count();
        let repos = self.store.list_skill_repos().await?;
        let shared_dir = targets::shared_agents_skills_dir(&home);
        let shared_skill_dirs = list_valid_skill_dirs(&shared_dir);
        let shared_skills_dir = shared_dir
            .is_dir()
            .then(|| shared_dir.display().to_string());
        Ok(SkillsOverview {
            skills: records.into_iter().map(to_view).collect(),
            tools: list_tool_statuses(&home, false),
            repos,
            ssot_dir: ssot.display().to_string(),
            shared_skills_dir,
            shared_skill_dirs,
            unmanaged_count,
            ignored_count,
        })
    }

    /// 扫描本机所有已配置工具 skills 目录中未纳入管理（或已管理）的 Skill。
    pub async fn discover_local(&self, include_ignored: bool) -> Result<Vec<DiscoveredSkillItem>> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let records = self.store.list_skills().await?;
        let items = self.discover_local_with_home(&home, &records).await?;
        Ok(if include_ignored {
            items
        } else {
            items.into_iter().filter(|i| !i.ignored).collect()
        })
    }

    async fn discover_local_with_home(
        &self,
        home: &Path,
        records: &[SkillRecord],
    ) -> Result<Vec<DiscoveredSkillItem>> {
        let ssot = ssot_skills_dir().ok();
        self.discover_local_with_dirs(home, ssot.as_deref(), records)
            .await
    }

    async fn discover_local_with_dirs(
        &self,
        home: &Path,
        ssot: Option<&Path>,
        records: &[SkillRecord],
    ) -> Result<Vec<DiscoveredSkillItem>> {
        let ignored: BTreeSet<String> = self
            .store
            .list_ignored_discoveries(IGNORED_KIND_SKILL)
            .await?
            .into_iter()
            .collect();
        let managed_dirs: BTreeSet<&str> = records.iter().map(|r| r.directory.as_str()).collect();
        let shared_dir = targets::shared_agents_skills_dir(home);
        let shared_dirs: BTreeSet<String> =
            list_valid_skill_dirs(&shared_dir).into_iter().collect();

        struct FoundEntry {
            name: String,
            description: Option<String>,
            sources: Vec<String>,
            source_paths: Vec<(String, String, PathBuf)>,
            sample_path: String,
            has_shared_copy: bool,
        }

        let mut found: BTreeMap<String, FoundEntry> = BTreeMap::new();

        for target in TOOL_TARGETS.iter().filter(|t| t.supports_skills) {
            let Some(dir) = targets::skills_dir(target.id, home) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let raw_dir = entry.file_name().to_string_lossy().to_string();
                let Some(valid_dir) = sanitize_install_name(&raw_dir) else {
                    continue;
                };
                if valid_dir != raw_dir {
                    continue;
                }
                let path = entry.path();
                // 仅识别包含 SKILL.md 的有效 Skill 目录，跳过空目录或缓存杂项。
                if !path.is_dir() || !path.join("SKILL.md").is_file() {
                    continue;
                }
                let (parsed_name, desc) = parse_skill_metadata(&path, &valid_dir);
                let row = found
                    .entry(valid_dir.clone())
                    .or_insert_with(|| FoundEntry {
                        name: parsed_name,
                        description: desc,
                        sources: Vec::new(),
                        source_paths: Vec::new(),
                        sample_path: path.display().to_string(),
                        has_shared_copy: shared_dirs.contains(&valid_dir),
                    });
                if !row.sources.iter().any(|s| s == target.id) {
                    row.sources.push(target.id.to_owned());
                    row.source_paths
                        .push((target.id.to_owned(), target.label.to_owned(), path));
                }
            }
        }

        // 同时纳入仅存在于共享目录 `~/.agents/skills` 的有效 Skills。
        for valid_dir in &shared_dirs {
            let path = shared_dir.join(valid_dir);
            if !path.is_dir() || !path.join("SKILL.md").is_file() {
                continue;
            }
            found.entry(valid_dir.clone()).or_insert_with(|| {
                let (parsed_name, desc) = parse_skill_metadata(&path, valid_dir);
                FoundEntry {
                    name: parsed_name,
                    description: desc,
                    sources: Vec::new(),
                    source_paths: Vec::new(),
                    sample_path: path.display().to_string(),
                    has_shared_copy: true,
                }
            });
        }

        let detected_shared_tools: Vec<&'static str> = TOOL_TARGETS
            .iter()
            .filter(|t| {
                t.supports_skills
                    && targets::reads_shared_agents_skills(t.id)
                    && targets::is_target_detected(t.id, home)
            })
            .map(|t| t.id)
            .collect();

        let items = found
            .into_iter()
            .map(|(directory, entry)| {
                // 选择比对基准并记录可读来源：优先 SSOT 既有副本，其次首个独立目录，再次共享目录副本。
                let ssot_candidate = ssot
                    .as_ref()
                    .map(|root| root.join(&directory))
                    .filter(|p| p.is_dir() && p.join("SKILL.md").is_file());
                let (baseline, baseline_source, baseline_label) = if let Some(path) = ssot_candidate
                {
                    (
                        Some(path),
                        Some("ssot".to_owned()),
                        Some("~/.byok/skills".to_owned()),
                    )
                } else if let Some((app_id, app_label, path)) = entry.source_paths.first() {
                    (
                        Some(path.clone()),
                        Some(app_id.clone()),
                        Some(app_label.clone()),
                    )
                } else if entry.has_shared_copy {
                    (
                        Some(shared_dir.join(&directory)),
                        Some("agents_shared".to_owned()),
                        Some("~/.agents/skills".to_owned()),
                    )
                } else {
                    (None, None, None)
                };

                let mut conflicts = Vec::new();
                if let Some(ref base) = baseline {
                    for (app_id, app_label, src_path) in &entry.source_paths {
                        if paths_alias(src_path, base) {
                            continue;
                        }
                        if let Ok(files) = diff_skill_dirs(base, src_path) {
                            if !files.is_empty() {
                                conflicts.push(SkillConflictDetail {
                                    app_id: app_id.clone(),
                                    app_label: app_label.clone(),
                                    files,
                                });
                            }
                        }
                    }
                    if entry.has_shared_copy {
                        let shared_copy = shared_dir.join(&directory);
                        if !paths_alias(&shared_copy, base) {
                            if let Ok(files) = diff_skill_dirs(base, &shared_copy) {
                                if !files.is_empty() {
                                    conflicts.push(SkillConflictDetail {
                                        app_id: "agents_shared".into(),
                                        app_label: "~/.agents/skills".into(),
                                        files,
                                    });
                                }
                            }
                        }
                    }
                }

                let shared_sources = if entry.has_shared_copy {
                    detected_shared_tools
                        .iter()
                        .filter(|id| !entry.sources.iter().any(|s| s == **id))
                        .map(|id| (*id).to_owned())
                        .collect()
                } else {
                    Vec::new()
                };

                DiscoveredSkillItem {
                    already_managed: managed_dirs.contains(directory.as_str()),
                    ignored: ignored.contains(&directory),
                    directory,
                    name: entry.name,
                    description: entry.description,
                    sources: entry.sources,
                    shared_sources,
                    has_shared_copy: entry.has_shared_copy,
                    baseline_source,
                    baseline_label,
                    conflicts,
                    sample_path: entry.sample_path,
                }
            })
            .collect();
        Ok(items)
    }

    /// 勾选导入本机已发现的 Skills：
    /// - 哈希与差异比对自动忽略 `*.bak*` 等临时备份文件；
    /// - 支持冲突策略（`preserve` 保留目标仅纳管 / `overwrite` 覆盖目标 / `skip` 跳过冲突项）；
    /// - 跳过与失败文案动态使用实际工具名（`target.label`），避免硬编码误导。
    pub async fn import_local_discovered(
        &self,
        directories: &[String],
        conflict_policy: ImportConflictPolicy,
        include_shared_sources: bool,
    ) -> Result<ImportSkillResult> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let ssot = ssot_skills_dir()?;
        let shared_dir = targets::shared_agents_skills_dir(&home);
        self.import_local_discovered_with_dirs(
            &home,
            &ssot,
            &shared_dir,
            directories,
            conflict_policy,
            include_shared_sources,
        )
        .await
    }

    async fn import_local_discovered_with_dirs(
        &self,
        home: &Path,
        ssot: &Path,
        shared_dir: &Path,
        directories: &[String],
        conflict_policy: ImportConflictPolicy,
        include_shared_sources: bool,
    ) -> Result<ImportSkillResult> {
        let wanted: BTreeSet<&str> = directories.iter().map(String::as_str).collect();
        let mut imported = 0usize;
        let mut merged = 0usize;
        let mut skipped = Vec::new();
        // 记录在第一遍中被跳过或发生冲突的工具组合，确保第二遍共享同步绝不绕过策略误删用户文件。
        let mut blocked_pairs = BTreeSet::<(String, String)>::new();

        for target in TOOL_TARGETS.iter().filter(|t| t.supports_skills) {
            let Some(dir) = targets::skills_dir(target.id, home) else {
                continue;
            };
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let raw_name = entry.file_name().to_string_lossy().to_string();
                if !wanted.contains(raw_name.as_str()) {
                    continue;
                }
                let Ok(directory) = require_valid_directory(&raw_name) else {
                    skipped.push(format!("{}: {raw_name} 目录名非法", target.label));
                    continue;
                };
                let src = entry.path();
                if !src.is_dir() || !src.join("SKILL.md").is_file() {
                    continue;
                }
                let dest = ssot.join(&directory);

                if !dest.exists() {
                    if let Err(err) = copy_dir_recursive(&src, &dest) {
                        skipped.push(format!(
                            "{}: 复制 {directory} 到统一目录失败 ({err})",
                            target.label
                        ));
                        blocked_pairs.insert((directory, target.id.to_owned()));
                        continue;
                    }
                } else if !paths_alias(&dest, &src) {
                    // 比对实质文件差异（忽略 `*.bak*`）。
                    let diff_files = diff_skill_dirs(&dest, &src).unwrap_or_default();
                    if !diff_files.is_empty() {
                        match conflict_policy {
                            ImportConflictPolicy::Skip => {
                                skipped.push(format!(
                                    "{}: {directory} 与统一目录存在差异（{}），已跳过",
                                    target.label,
                                    diff_files.join("、")
                                ));
                                blocked_pairs.insert((directory, target.id.to_owned()));
                                continue;
                            }
                            ImportConflictPolicy::Overwrite => {
                                // 若目标本身是符号链接或目录联接，拒绝整目录替换以免破坏外部链接关系。
                                if is_symlink(&src) {
                                    skipped.push(format!(
                                        "{}: {directory} 是符号链接或目录联接，已跳过覆盖以保护链接目标",
                                        target.label
                                    ));
                                    blocked_pairs.insert((directory, target.id.to_owned()));
                                    continue;
                                }
                                if let Err(err) = replace_dir_safely(&dest, &src) {
                                    skipped.push(format!(
                                        "{}: 覆盖 {directory} 失败 ({err})",
                                        target.label
                                    ));
                                    blocked_pairs.insert((directory, target.id.to_owned()));
                                    continue;
                                }
                            }
                            ImportConflictPolicy::Preserve => {
                                // 保留目标目录现有文件，仅纳入数据库统一记录。
                            }
                        }
                    }
                }

                if let Some(mut existing) = self.store.get_skill_by_directory(&directory).await? {
                    let mut apps: BTreeSet<String> =
                        existing.enabled_apps.iter().cloned().collect();
                    if apps.insert(target.id.to_owned()) {
                        existing.enabled_apps = apps.into_iter().collect();
                        self.store.upsert_skill(&existing).await?;
                        merged += 1;
                    }
                } else {
                    let (name, description) = parse_skill_metadata(&dest, &directory);
                    let hash = compute_dir_hash(&dest).ok();
                    let record = SkillRecord {
                        id: directory.clone(),
                        name,
                        description,
                        directory: directory.clone(),
                        repo_host: None,
                        repo_owner: None,
                        repo_name: None,
                        repo_branch: None,
                        repo_path: None,
                        readme_url: None,
                        content_hash: hash,
                        enabled_apps: vec![target.id.to_owned()],
                        installed_at_ms: 0,
                        updated_at_ms: 0,
                    };
                    self.store.upsert_skill(&record).await?;
                    imported += 1;
                }
            }
        }

        // 处理共享目录 `~/.agents/skills` 中的副本，以及按需为共享生效工具建立独立同步。
        for raw_dir in &wanted {
            let Ok(directory) = require_valid_directory(raw_dir) else {
                continue;
            };
            let shared_src = shared_dir.join(&directory);
            if !shared_src.is_dir() || !shared_src.join("SKILL.md").is_file() {
                continue;
            }
            let dest = ssot.join(&directory);
            if !dest.exists() {
                if let Err(err) = copy_dir_recursive(&shared_src, &dest) {
                    skipped.push(format!("~/.agents/skills: 复制 {directory} 失败 ({err})"));
                    continue;
                }
            } else if !paths_alias(&dest, &shared_src) {
                let diff_files = diff_skill_dirs(&dest, &shared_src).unwrap_or_default();
                if !diff_files.is_empty() {
                    match conflict_policy {
                        ImportConflictPolicy::Skip => {
                            skipped.push(format!(
                                "~/.agents/skills: {directory} 与统一目录存在差异（{}），已跳过",
                                diff_files.join("、")
                            ));
                        }
                        ImportConflictPolicy::Overwrite => {
                            if is_symlink(&shared_src) {
                                skipped.push(format!(
                                    "~/.agents/skills: {directory} 是符号链接或目录联接，已跳过覆盖以保护链接目标"
                                ));
                            } else if let Err(err) = replace_dir_safely(&dest, &shared_src) {
                                skipped.push(format!(
                                    "~/.agents/skills: 覆盖 {directory} 失败 ({err})"
                                ));
                            }
                        }
                        ImportConflictPolicy::Preserve => {
                            // 保留共享目录原文件，仅确保数据库已纳管。
                        }
                    }
                }
            }
            let mut record = match self.store.get_skill_by_directory(&directory).await? {
                Some(r) => r,
                None => {
                    let (name, description) = parse_skill_metadata(&dest, &directory);
                    let hash = compute_dir_hash(&dest).ok();
                    let new_rec = SkillRecord {
                        id: directory.clone(),
                        name,
                        description,
                        directory: directory.clone(),
                        repo_host: None,
                        repo_owner: None,
                        repo_name: None,
                        repo_branch: None,
                        repo_path: None,
                        readme_url: None,
                        content_hash: hash,
                        enabled_apps: Vec::new(),
                        installed_at_ms: 0,
                        updated_at_ms: 0,
                    };
                    imported += 1;
                    self.store.upsert_skill(&new_rec).await?
                }
            };
            if include_shared_sources {
                let mut apps: BTreeSet<String> = record.enabled_apps.iter().cloned().collect();
                let mut changed = false;
                for target in TOOL_TARGETS.iter().filter(|t| {
                    t.supports_skills
                        && targets::reads_shared_agents_skills(t.id)
                        && targets::is_target_detected(t.id, home)
                }) {
                    if apps.contains(target.id)
                        || blocked_pairs.contains(&(directory.clone(), target.id.to_owned()))
                    {
                        continue;
                    }
                    if let Some(app_dir) = targets::skills_dir(target.id, home) {
                        let target_entry = app_dir.join(&directory);
                        // 再次防御：若独立目录已存在且内容存在实质差异，绝不静默删目录覆盖。
                        if (target_entry.exists() || is_symlink(&target_entry))
                            && !paths_alias(&dest, &target_entry)
                        {
                            let has_diff = diff_skill_dirs(&dest, &target_entry)
                                .map(|files| !files.is_empty())
                                .unwrap_or(true);
                            if has_diff && conflict_policy != ImportConflictPolicy::Overwrite {
                                skipped.push(format!(
                                    "{}: {directory} 独立目录已存在且内容不同，已跳过建立同步",
                                    target.label
                                ));
                                continue;
                            }
                            if has_diff && is_symlink(&target_entry) {
                                skipped.push(format!(
                                    "{}: {directory} 是符号链接或目录联接，已跳过覆盖以保护链接目标",
                                    target.label
                                ));
                                continue;
                            }
                        }
                        match sync_skill_dir(&dest, &target_entry) {
                            Ok(()) => {
                                apps.insert(target.id.to_owned());
                                changed = true;
                                merged += 1;
                            }
                            Err(err) => {
                                skipped.push(format!(
                                    "{}: 同步共享 Skill {directory} 失败 ({err})",
                                    target.label
                                ));
                            }
                        }
                    }
                }
                if changed {
                    record.enabled_apps = apps.into_iter().collect();
                    self.store.upsert_skill(&record).await?;
                }
            }
        }

        Ok(ImportSkillResult {
            imported,
            merged,
            skipped,
        })
    }

    /// 创建本地 Skill（在 `~/.byok/skills/<dir>/SKILL.md` 生成标准模板）。
    pub async fn create_local(&self, input: CreateLocalSkillInput) -> Result<SkillView> {
        let directory = require_valid_directory(input.directory.trim())?;
        if self
            .store
            .get_skill_by_directory(&directory)
            .await?
            .is_some()
        {
            return Err(Error::Config(format!("Skill 目录 {directory} 已存在")));
        }
        let ssot = ssot_skills_dir()?;
        let dest = ssot.join(&directory);
        if dest.exists() || is_symlink(&dest) {
            return Err(Error::Config(format!(
                "Skill 目录 {directory} 在本地已存在，为避免覆盖原有文件请换一个目录名或先清理"
            )));
        }
        fs::create_dir_all(&dest)?;
        let display_name = input
            .name
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| directory.clone());
        let desc = input
            .description
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let markdown = input
            .content
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                format!(
                    "---\nname: {display_name}\ndescription: {}\n---\n\n# {display_name}\n\n在此编写该 Skill 的使用指引与工作流规范。\n",
                    desc.as_deref().unwrap_or("自定义本地 Skill")
                )
            });
        fs::write(dest.join("SKILL.md"), markdown)?;
        let hash = compute_dir_hash(&dest).ok();
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let enabled_apps = self
            .sync_initial_apps(&dest, &directory, &home, input.enabled_apps)
            .await?;

        let record = SkillRecord {
            id: directory.clone(),
            name: display_name,
            description: desc,
            directory,
            repo_host: None,
            repo_owner: None,
            repo_name: None,
            repo_branch: None,
            repo_path: None,
            readme_url: None,
            content_hash: hash,
            enabled_apps,
            installed_at_ms: 0,
            updated_at_ms: 0,
        };
        let saved = self.store.upsert_skill(&record).await?;
        Ok(to_view(saved))
    }

    /// 从任意本地文件夹路径导入 Skill 到 SSOT。
    pub async fn import_local_path(&self, input: ImportLocalPathInput) -> Result<SkillView> {
        let src = PathBuf::from(input.path.trim());
        if !src.is_dir() {
            return Err(Error::Config("指定的本地目录不存在".into()));
        }
        if !src.join("SKILL.md").is_file() {
            return Err(Error::Config(
                "指定目录中未找到 SKILL.md，请确认选择了正确的 Skill 文件夹".into(),
            ));
        }
        let dir_raw = src
            .file_name()
            .and_then(|v| v.to_str())
            .ok_or_else(|| Error::Config("无法识别目录名".into()))?;
        let directory = require_valid_directory(dir_raw)?;
        let existing = self.store.get_skill_by_directory(&directory).await?;
        let ssot = ssot_skills_dir()?;
        let dest = ssot.join(&directory);
        if !paths_alias(&src, &dest) {
            if let Some(ref rec) = existing {
                if rec.repo_owner.is_some() && rec.repo_name.is_some() {
                    return Err(Error::Config(format!(
                        "Skill {directory} 当前绑定了仓库 {}/{}，请先卸载后再从本地目录导入",
                        rec.repo_owner.as_deref().unwrap_or(""),
                        rec.repo_name.as_deref().unwrap_or("")
                    )));
                }
            } else if dest.exists() || is_symlink(&dest) {
                return Err(Error::Config(format!(
                    "SSOT 目录中已存在未托管的同名 Skill {directory}，为避免误覆盖请先处理后再导入"
                )));
            }
        }
        replace_dir_safely(&src, &dest)?;
        let (name, description) = parse_skill_metadata(&dest, &directory);
        let hash = compute_dir_hash(&dest).ok();
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let enabled_apps = self
            .sync_initial_apps(&dest, &directory, &home, input.enabled_apps)
            .await?;

        let record = SkillRecord {
            id: existing
                .as_ref()
                .map(|r| r.id.clone())
                .unwrap_or_else(|| directory.clone()),
            name,
            description,
            directory,
            repo_host: None,
            repo_owner: None,
            repo_name: None,
            repo_branch: None,
            repo_path: None,
            readme_url: None,
            content_hash: hash,
            enabled_apps,
            installed_at_ms: existing.as_ref().map(|r| r.installed_at_ms).unwrap_or(0),
            updated_at_ms: 0,
        };
        let saved = self.store.upsert_skill(&record).await?;
        Ok(to_view(saved))
    }

    /// 从上传的 `.zip` 字节流（Base64）安全导入一个或多个包含 `SKILL.md` 的 Skill。
    pub async fn import_local_zip(&self, input: ImportZipSkillInput) -> Result<ImportZipResult> {
        use base64::Engine;
        const MAX_ZIP_BYTES: usize = 24 * 1024 * 1024;

        let trimmed = input.base64.trim();
        if trimmed.is_empty() {
            return Err(Error::Config("Zip 文件内容为空".into()));
        }
        let raw_b64 = trimmed
            .split_once(";base64,")
            .map(|(_, rest)| rest)
            .unwrap_or(trimmed)
            .to_owned();
        let ssot = ssot_skills_dir()?;
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let tmp = tempfile::tempdir()?;
        let extract_dest = tmp.path().to_path_buf();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&raw_b64)
                .map_err(|e| Error::Config(format!("解析 Zip 上传数据失败：{e}")))?;
            if bytes.len() > MAX_ZIP_BYTES {
                return Err(Error::Config("Zip 文件超过 24 MiB 限制".into()));
            }
            repo::extract_zip_safely(&bytes, &extract_dest)
        })
        .await
        .map_err(|e| Error::Config(format!("解压上传 Zip 任务中断：{e}")))??;

        // 剥离单层包裹目录，并兼容压缩包根目录就是 SKILL.md 的情况。
        let mut root = tmp.path().to_path_buf();
        if let Ok(entries) = fs::read_dir(&root) {
            let items: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    let name = p.file_name().and_then(|v| v.to_str()).unwrap_or("");
                    name != "__MACOSX" && !name.starts_with('.')
                })
                .collect();
            if items.len() == 1 && items[0].is_dir() {
                root = items[0].clone();
            }
        }

        let fallback_name = Path::new(&input.filename)
            .file_stem()
            .and_then(|v| v.to_str())
            .and_then(sanitize_install_name)
            .unwrap_or_else(|| "imported-skill".into());

        let dummy_repo = SkillRepoRecord {
            host: "local".into(),
            owner: "zip".into(),
            name: fallback_name.clone(),
            branch: "local".into(),
            enabled: false,
            created_at_ms: 0,
        };
        let discovered = repo::scan_repo_skills(&root, &dummy_repo);
        if discovered.is_empty() {
            return Err(Error::Config(
                "Zip 包内未找到包含 SKILL.md 的有效 Skill 目录".into(),
            ));
        }

        let mut installed = Vec::new();
        let mut skipped = Vec::new();
        for item in discovered {
            let src_dir = if item.repo_path.is_empty() {
                root.clone()
            } else {
                root.join(&item.repo_path)
            };
            let dir_name =
                sanitize_install_name(&item.directory).unwrap_or_else(|| fallback_name.clone());
            let Ok(directory) = require_valid_directory(&dir_name) else {
                skipped.push(format!("{}: 目录名非法", item.name));
                continue;
            };
            let dest = ssot.join(&directory);
            if let Err(err) = replace_dir_safely(&src_dir, &dest) {
                skipped.push(format!("{directory}: 写入统一目录失败 ({err})"));
                continue;
            }
            let (name, description) = parse_skill_metadata(&dest, &directory);
            let hash = compute_dir_hash(&dest).ok();
            let existing = self.store.get_skill_by_directory(&directory).await?;
            let apps_to_sync = if !input.enabled_apps.is_empty() {
                input.enabled_apps.clone()
            } else {
                existing
                    .as_ref()
                    .map(|r| r.enabled_apps.clone())
                    .unwrap_or_default()
            };
            let enabled_apps = match self
                .sync_initial_apps(&dest, &directory, &home, apps_to_sync)
                .await
            {
                Ok(apps) => apps,
                Err(err) => {
                    skipped.push(format!("{directory}: 已导入，但同步部分工具失败 ({err})"));
                    existing
                        .as_ref()
                        .map(|r| r.enabled_apps.clone())
                        .unwrap_or_default()
                }
            };
            let record = SkillRecord {
                id: existing
                    .as_ref()
                    .map(|r| r.id.clone())
                    .unwrap_or_else(|| directory.clone()),
                name,
                description,
                directory,
                repo_host: None,
                repo_owner: None,
                repo_name: None,
                repo_branch: None,
                repo_path: None,
                readme_url: None,
                content_hash: hash,
                enabled_apps,
                installed_at_ms: existing.as_ref().map(|r| r.installed_at_ms).unwrap_or(0),
                updated_at_ms: 0,
            };
            let saved = self.store.upsert_skill(&record).await?;
            installed.push(to_view(saved));
        }

        if installed.is_empty() {
            return Err(Error::Config(format!(
                "未能导入任何 Skill：{}",
                skipped.join("；")
            )));
        }

        Ok(ImportZipResult { installed, skipped })
    }

    async fn sync_initial_apps(
        &self,
        ssot_skill: &Path,
        directory: &str,
        home: &Path,
        apps: Vec<String>,
    ) -> Result<Vec<String>> {
        let mut enabled = BTreeSet::new();
        for app_id in apps {
            let Some(target) = targets::find_target(&app_id) else {
                continue;
            };
            if !target.supports_skills {
                continue;
            }
            if let Some(app_dir) = targets::skills_dir(&app_id, home) {
                sync_skill_dir(ssot_skill, &app_dir.join(directory))?;
                enabled.insert(app_id);
            }
        }
        Ok(enabled.into_iter().collect())
    }

    /// 切换某个 Skill 在某个 AI 工具中的启用状态（symlink/junction 同步或移除）。
    pub async fn set_app_enabled(
        &self,
        id: &str,
        app_id: &str,
        enabled: bool,
    ) -> Result<SkillView> {
        let target = targets::find_target(app_id)
            .ok_or_else(|| Error::Config(format!("未知工具：{app_id}")))?;
        if !target.supports_skills {
            return Err(Error::Config(format!("{} 暂不支持 Skills", target.label)));
        }
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let record = self
            .store
            .get_skill(id)
            .await?
            .ok_or_else(|| Error::Config(format!("未找到 Skill：{id}")))?;
        let directory = require_valid_directory(&record.directory)?;
        let ssot = ssot_skills_dir()?;
        let src = ssot.join(&directory);
        let app_dir = targets::skills_dir(app_id, &home)
            .ok_or_else(|| Error::Config("无法定位工具 skills 目录".into()))?;
        let dest = app_dir.join(&directory);

        if enabled {
            sync_skill_dir(&src, &dest)?;
        } else {
            remove_skill_entry(&dest, &ssot)?;
        }

        let mut next: BTreeSet<String> = record.enabled_apps.into_iter().collect();
        if enabled {
            next.insert(app_id.to_owned());
        } else {
            next.remove(app_id);
        }
        let apps: Vec<String> = next.into_iter().collect();
        let saved = self.store.set_skill_apps(id, &apps).await?;
        Ok(to_view(saved))
    }

    pub async fn bulk_set_app(
        &self,
        app_id: &str,
        skill_ids: &[String],
        enabled: bool,
    ) -> Result<BulkToggleSkillResult> {
        let mut updated = 0usize;
        let mut failed = Vec::new();
        for id in skill_ids {
            match self.set_app_enabled(id, app_id, enabled).await {
                Ok(_) => updated += 1,
                Err(err) => failed.push(format!("{id}: {err}")),
            }
        }
        Ok(BulkToggleSkillResult { updated, failed })
    }

    /// 卸载 Skill：从所有已启用工具移除链接，再删除 SSOT 目录与数据库记录。
    pub async fn uninstall(&self, id: &str, delete_files: bool) -> Result<()> {
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let ssot = ssot_skills_dir()?;
        if let Some(record) = self.store.get_skill(id).await? {
            if let Ok(directory) = require_valid_directory(&record.directory) {
                for app_id in &record.enabled_apps {
                    if let Some(app_dir) = targets::skills_dir(app_id, &home) {
                        let _ = remove_skill_entry(&app_dir.join(&directory), &ssot);
                    }
                }
                if delete_files {
                    let ssot_skill = ssot.join(&directory);
                    if ssot_skill.exists() || is_symlink(&ssot_skill) {
                        let _ = remove_skill_entry(&ssot_skill, &ssot);
                    }
                }
            }
        }
        self.store.delete_skill(id).await?;
        Ok(())
    }

    pub async fn ignore_discovered(&self, directories: &[String]) -> Result<()> {
        self.store
            .ignore_discoveries(IGNORED_KIND_SKILL, directories)
            .await
    }

    pub async fn clear_ignored(&self) -> Result<()> {
        self.store
            .clear_ignored_discoveries(IGNORED_KIND_SKILL)
            .await
    }

    /// 仓库管理：新增或更新仓库配置。
    pub async fn add_repo(
        &self,
        url_or_slug: &str,
        branch: Option<&str>,
    ) -> Result<SkillRepoRecord> {
        let repo = parse_repo_input(url_or_slug, branch)?;
        self.repo_cache.clear();
        self.store.upsert_skill_repo(&repo).await
    }

    pub async fn set_repo_enabled(
        &self,
        host: &str,
        owner: &str,
        name: &str,
        enabled: bool,
    ) -> Result<()> {
        let repos = self.store.list_skill_repos().await?;
        if let Some(mut repo) = repos
            .into_iter()
            .find(|r| r.host == host && r.owner == owner && r.name == name)
        {
            repo.enabled = enabled;
            self.store.upsert_skill_repo(&repo).await?;
        }
        Ok(())
    }

    pub async fn remove_repo(&self, host: &str, owner: &str, name: &str) -> Result<bool> {
        self.repo_cache.clear();
        self.store.delete_skill_repo(host, owner, name).await
    }

    pub async fn discover_repos(&self, force_refresh: bool) -> Result<RepoDiscoveryResult> {
        const DISCOVERY_MAX_CONCURRENCY: usize = 3;

        let repos = self.store.list_skill_repos().await?;
        let client = self.repo_http_client().await?;
        let enabled_repos: Vec<SkillRepoRecord> = repos.into_iter().filter(|r| r.enabled).collect();
        let semaphore = std::sync::Arc::new(tokio::sync::Semaphore::new(DISCOVERY_MAX_CONCURRENCY));
        let tasks = enabled_repos.iter().map(|repo| {
            let cache = self.repo_cache.clone();
            let client = client.clone();
            let repo = repo.clone();
            let semaphore = std::sync::Arc::clone(&semaphore);
            async move {
                let _permit = semaphore.acquire_owned().await.ok();
                discover_repo(&cache, &client, &repo, force_refresh).await
            }
        });
        let results = futures_util::future::join_all(tasks).await;

        let mut skills = Vec::new();
        let mut failures = Vec::new();
        for (repo, outcome) in enabled_repos.into_iter().zip(results) {
            match outcome {
                Ok(list) => skills.extend(list),
                Err(err) => failures.push(RepoFailure {
                    host: repo.host,
                    owner: repo.owner,
                    name: repo.name,
                    branch: repo.branch,
                    error: err.to_string(),
                }),
            }
        }
        skills.sort_by_key(|a| a.name.to_lowercase());
        Ok(RepoDiscoveryResult { skills, failures })
    }

    pub async fn search_skills_sh(
        &self,
        query: &str,
        limit: usize,
    ) -> Result<SkillsShSearchResult> {
        let client = self.repo_http_client().await?;
        search_skills_sh(&self.skills_sh_cache, &client, query, limit).await
    }

    pub async fn install_from_repo(&self, input: InstallRepoSkillInput) -> Result<SkillView> {
        let directory = require_valid_directory(input.directory.trim())?;
        let repo = SkillRepoRecord {
            host: input.host.trim().to_ascii_lowercase(),
            owner: input.owner.trim().to_owned(),
            name: input.name.trim().to_owned(),
            branch: input.branch.trim().to_owned(),
            enabled: true,
            created_at_ms: 0,
        };
        let client = self.repo_http_client().await?;
        let tmp = tempfile::tempdir()?;
        let (root, resolved_branch) =
            download_and_extract_repo_with_branch(&client, &repo, tmp.path()).await?;
        let mut scan_repo = repo.clone();
        scan_repo.branch = resolved_branch.clone();
        // 兼容 skills.sh：上游只返回 skillId 短名而不提供仓内子路径；
        // 当 repo_path 为空时自动扫描解压目录，按目录名或技能名精准定位真实 SKILL.md 路径。
        let requested_path = input.repo_path.trim().to_owned();
        let resolved_path = if !requested_path.is_empty() {
            requested_path
        } else {
            let candidates = scan_repo_skills(&root, &scan_repo);
            candidates
                .iter()
                .find(|s| s.directory.eq_ignore_ascii_case(&directory))
                .or_else(|| {
                    candidates
                        .iter()
                        .find(|s| s.name.eq_ignore_ascii_case(&directory))
                })
                .map(|s| s.repo_path.clone())
                .ok_or_else(|| {
                    Error::Config(format!(
                        "在仓库 {}/{} 中未找到 Skill 目录：{directory}",
                        repo.owner, repo.name
                    ))
                })?
        };
        let (src_dir, hash) = compute_repo_skill_hash(&root, &resolved_path)?;
        let ssot = ssot_skills_dir()?;
        let dest = ssot.join(&directory);
        replace_dir_safely(&src_dir, &dest)?;
        let (name, description) = parse_skill_metadata(&dest, &directory);
        let readme_url = Some(if resolved_path.is_empty() {
            format!(
                "https://{}/{}/{}/tree/{}",
                repo.host, repo.owner, repo.name, resolved_branch
            )
        } else {
            format!(
                "https://{}/{}/{}/tree/{}/{}",
                repo.host, repo.owner, repo.name, resolved_branch, resolved_path
            )
        });
        let home = user_home_dir().ok_or_else(|| Error::Config("无法解析用户主目录".into()))?;
        let existing = self.store.get_skill_by_directory(&directory).await?;
        let apps_to_sync = if !input.enabled_apps.is_empty() {
            input.enabled_apps
        } else {
            existing
                .as_ref()
                .map(|r| r.enabled_apps.clone())
                .unwrap_or_default()
        };
        let enabled_apps = self
            .sync_initial_apps(&dest, &directory, &home, apps_to_sync)
            .await?;

        let record = SkillRecord {
            id: existing
                .as_ref()
                .map(|r| r.id.clone())
                .unwrap_or_else(|| directory.clone()),
            name,
            description,
            directory,
            repo_host: Some(repo.host),
            repo_owner: Some(repo.owner),
            repo_name: Some(repo.name),
            repo_branch: Some(resolved_branch),
            repo_path: Some(resolved_path),
            readme_url,
            content_hash: Some(hash),
            enabled_apps,
            installed_at_ms: existing.as_ref().map(|r| r.installed_at_ms).unwrap_or(0),
            updated_at_ms: 0,
        };
        let saved = self.store.upsert_skill(&record).await?;
        Ok(to_view(saved))
    }

    pub async fn check_updates(&self) -> Result<Vec<SkillUpdateCheckItem>> {
        let records = self.store.list_skills().await?;
        let client = self.repo_http_client().await?;
        // 按仓库坐标 (host, owner, name, branch) 分组，同仓库多技能仅下载解压一次。
        let mut grouped: std::collections::BTreeMap<
            (String, String, String, String),
            Vec<SkillRecord>,
        > = std::collections::BTreeMap::new();
        for rec in records {
            let (Some(host), Some(owner), Some(name)) = (
                rec.repo_host.clone(),
                rec.repo_owner.clone(),
                rec.repo_name.clone(),
            ) else {
                continue;
            };
            let branch = rec.repo_branch.clone().unwrap_or_else(|| "main".into());
            grouped
                .entry((host, owner, name, branch))
                .or_default()
                .push(rec);
        }

        let mut results = Vec::new();
        for ((host, owner, name, branch), group) in grouped {
            let repo = SkillRepoRecord {
                host,
                owner,
                name,
                branch,
                enabled: true,
                created_at_ms: 0,
            };
            let tmp = tempfile::tempdir()?;
            match download_and_extract_repo(&client, &repo, tmp.path()).await {
                Ok(root) => {
                    for rec in group {
                        let repo_path = rec.repo_path.unwrap_or_default();
                        match compute_repo_skill_hash(&root, &repo_path) {
                            Ok((_, remote_hash)) => {
                                let has_update =
                                    rec.content_hash.as_deref() != Some(remote_hash.as_str());
                                results.push(SkillUpdateCheckItem {
                                    id: rec.id,
                                    name: rec.name,
                                    directory: rec.directory,
                                    has_update,
                                    error: None,
                                });
                            }
                            Err(e) => results.push(SkillUpdateCheckItem {
                                id: rec.id,
                                name: rec.name,
                                directory: rec.directory,
                                has_update: false,
                                error: Some(e.to_string()),
                            }),
                        }
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    for rec in group {
                        results.push(SkillUpdateCheckItem {
                            id: rec.id,
                            name: rec.name,
                            directory: rec.directory,
                            has_update: false,
                            error: Some(msg.clone()),
                        });
                    }
                }
            }
        }
        Ok(results)
    }

    pub async fn update_skill(&self, id: &str) -> Result<SkillView> {
        let rec = self
            .store
            .get_skill(id)
            .await?
            .ok_or_else(|| Error::Config(format!("未找到 Skill：{id}")))?;
        let (Some(host), Some(owner), Some(name)) = (rec.repo_host, rec.repo_owner, rec.repo_name)
        else {
            return Err(Error::Config("本地 Skill 不支持从仓库更新".into()));
        };
        self.install_from_repo(InstallRepoSkillInput {
            host,
            owner,
            name,
            branch: rec.repo_branch.unwrap_or_else(|| "main".into()),
            repo_path: rec.repo_path.unwrap_or_default(),
            directory: rec.directory,
            enabled_apps: rec.enabled_apps,
        })
        .await
    }
}

fn list_valid_skill_dirs(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let raw = entry.file_name().to_string_lossy().to_string();
        if let Some(valid) = sanitize_install_name(&raw) {
            let path = entry.path();
            if valid == raw && path.is_dir() && path.join("SKILL.md").is_file() {
                out.push(valid);
            }
        }
    }
    out.sort();
    out
}

fn to_view(r: SkillRecord) -> SkillView {
    let source_kind = if r.repo_owner.is_some() && r.repo_name.is_some() {
        "repo"
    } else {
        "local"
    };
    SkillView {
        id: r.id,
        name: r.name,
        description: r.description,
        directory: r.directory,
        source_kind: source_kind.into(),
        repo_host: r.repo_host,
        repo_owner: r.repo_owner,
        repo_name: r.repo_name,
        repo_branch: r.repo_branch,
        repo_path: r.repo_path,
        readme_url: r.readme_url,
        content_hash: r.content_hash,
        enabled_apps: r.enabled_apps,
        installed_at_ms: r.installed_at_ms,
        updated_at_ms: r.updated_at_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::sync::parse_frontmatter;
    use super::*;

    #[test]
    fn sanitize_and_require_valid_directory_block_traversal() {
        assert_eq!(sanitize_install_name("my-skill"), Some("my-skill".into()));
        assert_eq!(sanitize_install_name("../evil"), None);
        assert_eq!(sanitize_install_name("a/b"), None);
        assert_eq!(sanitize_install_name("a\\b"), None);
        assert_eq!(sanitize_install_name(".hidden"), None);
        assert!(require_valid_directory(" valid-name ").is_err());
        assert_eq!(require_valid_directory("valid-name").unwrap(), "valid-name");
    }

    #[test]
    fn parse_frontmatter_handles_folded_description_and_quotes() {
        let md =
            "---\nname: \"ui-design\"\ndescription: >\n  生产级 UI/UX\n  设计方法论\n---\n\n# Body";
        let (name, desc) = parse_frontmatter(md);
        assert_eq!(name.as_deref(), Some("ui-design"));
        assert_eq!(desc.as_deref(), Some("生产级 UI/UX 设计方法论"));
    }

    #[test]
    fn parse_repo_input_supports_shorthand_and_github_tree_urls() {
        let a = parse_repo_input("anthropics/skills", None).unwrap();
        assert_eq!(a.host, "github.com");
        assert_eq!(a.owner, "anthropics");
        assert_eq!(a.name, "skills");
        assert_eq!(a.branch, "main");

        let b = parse_repo_input("https://github.com/obra/superpowers/tree/dev", None).unwrap();
        assert_eq!(b.branch, "dev");

        assert!(parse_repo_input("owner/../evil", None).is_err());
    }

    #[test]
    fn skill_sync_and_unlink_never_delete_ssot_source() {
        let dir = tempfile::tempdir().unwrap();
        let ssot = dir.path().join("ssot");
        let src = ssot.join("demo-skill");
        let app_dest = dir.path().join("claude").join("skills").join("demo-skill");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("SKILL.md"), "---\nname: demo\n---\n").unwrap();

        sync_skill_dir(&src, &app_dest).unwrap();
        assert!(app_dest.join("SKILL.md").is_file());

        remove_skill_entry(&app_dest, &ssot).unwrap();
        assert!(!app_dest.exists());
        assert!(src.join("SKILL.md").is_file());
    }

    #[test]
    fn dir_hash_and_diff_ignore_bak_files_but_catch_real_changes() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        std::fs::create_dir_all(&left).unwrap();
        std::fs::create_dir_all(&right).unwrap();
        std::fs::write(left.join("SKILL.md"), "---\nname: demo\n---\nsame").unwrap();
        std::fs::write(left.join("SKILL.md.bak-20261127183934"), "old1").unwrap();
        std::fs::write(right.join("SKILL.md"), "---\nname: demo\n---\nsame").unwrap();
        std::fs::write(right.join("SKILL.md.bak-1795776034591"), "old2").unwrap();
        std::fs::write(right.join("notes.tmp"), "temp").unwrap();

        assert_eq!(
            compute_dir_hash(&left).unwrap(),
            compute_dir_hash(&right).unwrap()
        );
        assert!(diff_skill_dirs(&left, &right).unwrap().is_empty());

        std::fs::write(right.join("SKILL.md"), "---\nname: demo\n---\nchanged").unwrap();
        assert_eq!(diff_skill_dirs(&left, &right).unwrap(), vec!["SKILL.md"]);
    }

    #[tokio::test]
    async fn discover_and_import_separate_shared_sources_and_report_dynamic_labels() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let ssot = dir.path().join("ssot");
        let shared = targets::shared_agents_skills_dir(&home);

        // 模拟本机环境：Claude 独立目录与共享目录都有 backend-development（仅 .bak 不同），
        // Antigravity 独立目录含实质差异，Codex / ZCode / GrokBuild 目录存在但无独立 Skill。
        let claude_skill = home
            .join(".claude")
            .join("skills")
            .join("backend-development");
        let agy_skill = home
            .join(".gemini")
            .join("config")
            .join("skills")
            .join("backend-development");
        let shared_skill = shared.join("backend-development");
        std::fs::create_dir_all(&claude_skill).unwrap();
        std::fs::create_dir_all(&agy_skill).unwrap();
        std::fs::create_dir_all(&shared_skill).unwrap();
        std::fs::create_dir_all(home.join(".codex").join("skills")).unwrap();
        std::fs::create_dir_all(home.join(".zcode")).unwrap();
        std::fs::create_dir_all(home.join(".grok")).unwrap();

        std::fs::write(
            claude_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nv1",
        )
        .unwrap();
        std::fs::write(
            shared_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nv1",
        )
        .unwrap();
        std::fs::write(shared_skill.join("SKILL.md.bak-20261102"), "old").unwrap();
        std::fs::write(
            agy_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nv2-conflict",
        )
        .unwrap();
        std::fs::write(agy_skill.join("SKILL.md.bak-20261127"), "old").unwrap();

        let store = Store::connect("sqlite::memory:").await.unwrap();
        let clients = crate::network::NetworkClients::new(store.clone());
        let service = SkillsService::new(store.clone(), clients);

        // 测试跳过冲突模式：应动态报错为 Antigravity 而非 MiniMax Code。
        let res = service
            .import_local_discovered_with_dirs(
                &home,
                &ssot,
                &shared,
                &["backend-development".into()],
                ImportConflictPolicy::Skip,
                false,
            )
            .await
            .unwrap();
        assert_eq!(res.imported, 1);
        assert_eq!(res.skipped.len(), 1);
        assert!(
            res.skipped[0].starts_with("Antigravity:"),
            "{}",
            res.skipped[0]
        );
        assert!(res.skipped[0].contains("SKILL.md"));
        assert!(!res.skipped[0].contains("MiniMax"));

        // 测试保留目标模式：不报错且同时将 Antigravity 纳管。
        let preserve = service
            .import_local_discovered_with_dirs(
                &home,
                &ssot,
                &shared,
                &["backend-development".into()],
                ImportConflictPolicy::Preserve,
                false,
            )
            .await
            .unwrap();
        assert!(preserve.skipped.is_empty());
        assert_eq!(preserve.merged, 1);
        // Antigravity 目标文件内容原封不动保留。
        assert_eq!(
            std::fs::read_to_string(agy_skill.join("SKILL.md")).unwrap(),
            "---\nname: backend-development\n---\nv2-conflict"
        );
        // SSOT 副本中不包含任何 .bak 备份文件。
        assert!(!ssot
            .join("backend-development")
            .join("SKILL.md.bak-20261127")
            .exists());

        // 校验共享目录识别：传入 None 隔离本机 ~/.byok/skills，确保基准稳定回退为 claude_code。
        let records = store.list_skills().await.unwrap();
        let discovered = service
            .discover_local_with_dirs(&home, None, &records)
            .await
            .unwrap();
        let item = discovered
            .iter()
            .find(|d| d.directory == "backend-development")
            .unwrap();
        assert!(item.sources.contains(&"claude_code".to_owned()));
        assert!(item.sources.contains(&"antigravity".to_owned()));
        assert!(item.shared_sources.contains(&"codex".to_owned()));
        assert!(item.shared_sources.contains(&"zcode".to_owned()));
        assert!(item.shared_sources.contains(&"grok_build".to_owned()));
        assert!(item.has_shared_copy);
        assert_eq!(item.baseline_source.as_deref(), Some("claude_code"));
        assert_eq!(item.baseline_label.as_deref(), Some("Claude Code"));
    }

    #[tokio::test]
    async fn skip_policy_with_include_shared_sources_never_overwrites_conflicting_dir() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let ssot = dir.path().join("ssot");
        let shared = targets::shared_agents_skills_dir(&home);

        // Claude 作为首个独立基准，Codex 独立目录含用户修改且与 Claude 冲突，ZCode 无独立目录。
        let claude_skill = home
            .join(".claude")
            .join("skills")
            .join("backend-development");
        let codex_skill = home
            .join(".codex")
            .join("skills")
            .join("backend-development");
        let shared_skill = shared.join("backend-development");
        let empty_cache = home.join(".claude").join("skills").join("empty-cache");
        std::fs::create_dir_all(&claude_skill).unwrap();
        std::fs::create_dir_all(&codex_skill).unwrap();
        std::fs::create_dir_all(&shared_skill).unwrap();
        std::fs::create_dir_all(&empty_cache).unwrap();
        std::fs::create_dir_all(home.join(".zcode")).unwrap();

        std::fs::write(
            claude_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nbase",
        )
        .unwrap();
        std::fs::write(
            codex_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nuser-custom",
        )
        .unwrap();
        std::fs::write(
            shared_skill.join("SKILL.md"),
            "---\nname: backend-development\n---\nbase",
        )
        .unwrap();

        let store = Store::connect("sqlite::memory:").await.unwrap();
        let clients = crate::network::NetworkClients::new(store.clone());
        let service = SkillsService::new(store.clone(), clients);

        // 发现时应过滤无 SKILL.md 的空目录。
        let records = store.list_skills().await.unwrap();
        let discovered = service
            .discover_local_with_home(&home, &records)
            .await
            .unwrap();
        assert!(!discovered.iter().any(|d| d.directory == "empty-cache"));

        // Skip + include_shared_sources = true：Codex 必须保持 user-custom 原文不被覆盖，ZCode 应正常同步。
        let res = service
            .import_local_discovered_with_dirs(
                &home,
                &ssot,
                &shared,
                &["backend-development".into()],
                ImportConflictPolicy::Skip,
                true,
            )
            .await
            .unwrap();
        assert_eq!(res.imported, 1);
        assert!(res.skipped.iter().any(|s| s.starts_with("Codex:")));
        assert_eq!(
            std::fs::read_to_string(codex_skill.join("SKILL.md")).unwrap(),
            "---\nname: backend-development\n---\nuser-custom"
        );
        assert!(home
            .join(".zcode")
            .join("skills")
            .join("backend-development")
            .join("SKILL.md")
            .is_file());
    }

    #[test]
    fn replace_dir_safely_is_noop_for_same_path_alias() {
        let dir = tempfile::tempdir().unwrap();
        let skill = dir.path().join("demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(skill.join("SKILL.md"), "keep-me").unwrap();
        replace_dir_safely(&skill, &skill).unwrap();
        assert_eq!(
            std::fs::read_to_string(skill.join("SKILL.md")).unwrap(),
            "keep-me"
        );
        // 拒绝源目录是目标目录的祖先（防无限递归复制）。
        let nested = skill.join("child").join("nested");
        assert!(replace_dir_safely(&skill, &nested).is_err());
    }

    #[test]
    fn extract_zip_safely_supports_nested_skill_and_blocks_zip_slip() {
        use std::io::Write;

        let make_zip = |entry_name: &str, content: &str| -> Vec<u8> {
            let mut buf = Vec::new();
            {
                let mut writer = zip::ZipWriter::new(std::io::Cursor::new(&mut buf));
                let opts = zip::write::SimpleFileOptions::default();
                writer.start_file(entry_name, opts).unwrap();
                writer.write_all(content.as_bytes()).unwrap();
                writer.finish().unwrap();
            }
            buf
        };

        let ok_zip = make_zip("demo-skill/SKILL.md", "---\nname: demo-skill\n---\n");
        let dir = tempfile::tempdir().unwrap();
        repo::extract_zip_safely(&ok_zip, dir.path()).unwrap();
        assert!(dir.path().join("demo-skill").join("SKILL.md").is_file());

        let evil_zip = make_zip("../escape/SKILL.md", "evil");
        let dir2 = tempfile::tempdir().unwrap();
        assert!(repo::extract_zip_safely(&evil_zip, dir2.path()).is_err());
    }
}
