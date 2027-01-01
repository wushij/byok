//! Skills 管理面 HTTP 路由：已安装列表、矩阵开关、本地新建/导入、仓库管理/发现/安装与更新检查。

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    Json,
};
use serde::Deserialize;

use crate::{
    skills::{
        repo::RepoDiscoveryResult, skills_sh::SkillsShSearchResult, BulkToggleSkillResult,
        CreateLocalSkillInput, DiscoveredSkillItem, ImportLocalPathInput, ImportSkillResult,
        ImportZipResult, ImportZipSkillInput, InstallRepoSkillInput, SkillUpdateCheckItem,
        SkillView, SkillsOverview,
    },
    store::SkillRepoRecord,
    Result,
};

use super::ControlService;

#[derive(Debug, Deserialize)]
pub struct DiscoverLocalQuery {
    #[serde(default)]
    pub include_ignored: bool,
}

#[derive(Debug, Deserialize)]
pub struct DiscoverReposQuery {
    #[serde(default)]
    pub force: bool,
}

#[derive(Debug, Deserialize)]
pub struct SearchSkillsShQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_search_limit")]
    pub limit: usize,
}

fn default_search_limit() -> usize {
    40
}

#[derive(Debug, Deserialize)]
pub struct UninstallQuery {
    #[serde(default = "default_true")]
    pub delete_files: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize)]
pub struct ToggleAppInput {
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct BulkToggleInput {
    pub app_id: String,
    pub skill_ids: Vec<String>,
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
pub struct DirectoriesInput {
    pub directories: Vec<String>,
    #[serde(default)]
    pub conflict_policy: crate::skills::ImportConflictPolicy,
    #[serde(default)]
    pub include_shared_sources: bool,
}

#[derive(Debug, Deserialize)]
pub struct AddRepoInput {
    pub url: String,
    pub branch: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct RepoKeyInput {
    pub host: String,
    pub owner: String,
    pub name: String,
    #[serde(default)]
    pub enabled: Option<bool>,
}

pub async fn overview(State(service): State<ControlService>) -> Result<Json<SkillsOverview>> {
    Ok(Json(service.skills().overview().await?))
}

pub async fn create_local(
    State(service): State<ControlService>,
    Json(input): Json<CreateLocalSkillInput>,
) -> Result<Json<SkillView>> {
    Ok(Json(service.skills().create_local(input).await?))
}

pub async fn import_local_path(
    State(service): State<ControlService>,
    Json(input): Json<ImportLocalPathInput>,
) -> Result<Json<SkillView>> {
    Ok(Json(service.skills().import_local_path(input).await?))
}

pub async fn import_local_zip(
    State(service): State<ControlService>,
    Json(input): Json<ImportZipSkillInput>,
) -> Result<Json<ImportZipResult>> {
    Ok(Json(service.skills().import_local_zip(input).await?))
}

pub async fn toggle_app(
    State(service): State<ControlService>,
    Path((id, app_id)): Path<(String, String)>,
    Json(input): Json<ToggleAppInput>,
) -> Result<Json<SkillView>> {
    Ok(Json(
        service
            .skills()
            .set_app_enabled(&id, &app_id, input.enabled)
            .await?,
    ))
}

pub async fn bulk_toggle(
    State(service): State<ControlService>,
    Json(input): Json<BulkToggleInput>,
) -> Result<Json<BulkToggleSkillResult>> {
    Ok(Json(
        service
            .skills()
            .bulk_set_app(&input.app_id, &input.skill_ids, input.enabled)
            .await?,
    ))
}

pub async fn uninstall(
    State(service): State<ControlService>,
    Path(id): Path<String>,
    Query(query): Query<UninstallQuery>,
) -> Result<StatusCode> {
    service.skills().uninstall(&id, query.delete_files).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn discover_local(
    State(service): State<ControlService>,
    Query(query): Query<DiscoverLocalQuery>,
) -> Result<Json<Vec<DiscoveredSkillItem>>> {
    Ok(Json(
        service
            .skills()
            .discover_local(query.include_ignored)
            .await?,
    ))
}

pub async fn import_local_discovered(
    State(service): State<ControlService>,
    Json(input): Json<DirectoriesInput>,
) -> Result<Json<ImportSkillResult>> {
    Ok(Json(
        service
            .skills()
            .import_local_discovered(
                &input.directories,
                input.conflict_policy,
                input.include_shared_sources,
            )
            .await?,
    ))
}

pub async fn ignore_discovered(
    State(service): State<ControlService>,
    Json(input): Json<DirectoriesInput>,
) -> Result<StatusCode> {
    service
        .skills()
        .ignore_discovered(&input.directories)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn clear_ignored(State(service): State<ControlService>) -> Result<StatusCode> {
    service.skills().clear_ignored().await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn add_repo(
    State(service): State<ControlService>,
    Json(input): Json<AddRepoInput>,
) -> Result<Json<SkillRepoRecord>> {
    Ok(Json(
        service
            .skills()
            .add_repo(&input.url, input.branch.as_deref())
            .await?,
    ))
}

pub async fn toggle_repo(
    State(service): State<ControlService>,
    Json(input): Json<RepoKeyInput>,
) -> Result<StatusCode> {
    service
        .skills()
        .set_repo_enabled(
            &input.host,
            &input.owner,
            &input.name,
            input.enabled.unwrap_or(true),
        )
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_repo(
    State(service): State<ControlService>,
    Json(input): Json<RepoKeyInput>,
) -> Result<StatusCode> {
    service
        .skills()
        .remove_repo(&input.host, &input.owner, &input.name)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn discover_repos(
    State(service): State<ControlService>,
    Query(query): Query<DiscoverReposQuery>,
) -> Result<Json<RepoDiscoveryResult>> {
    Ok(Json(service.skills().discover_repos(query.force).await?))
}

pub async fn search_skills_sh(
    State(service): State<ControlService>,
    Query(query): Query<SearchSkillsShQuery>,
) -> Result<Json<SkillsShSearchResult>> {
    Ok(Json(
        service
            .skills()
            .search_skills_sh(&query.q, query.limit)
            .await?,
    ))
}

pub async fn install_from_repo(
    State(service): State<ControlService>,
    Json(input): Json<InstallRepoSkillInput>,
) -> Result<Json<SkillView>> {
    Ok(Json(service.skills().install_from_repo(input).await?))
}

pub async fn check_updates(
    State(service): State<ControlService>,
) -> Result<Json<Vec<SkillUpdateCheckItem>>> {
    Ok(Json(service.skills().check_updates().await?))
}

pub async fn update_skill(
    State(service): State<ControlService>,
    Path(id): Path<String>,
) -> Result<Json<SkillView>> {
    Ok(Json(service.skills().update_skill(&id).await?))
}
