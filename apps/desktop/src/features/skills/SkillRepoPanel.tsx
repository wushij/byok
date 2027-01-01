import { Download, ExternalLink, Plus, RefreshCw, Trash2 } from "lucide-react";
import { useCallback, useEffect, useMemo, useState } from "react";
import {
  api,
  type DiscoverableRepoSkill,
  type RepoFailure,
  type SkillRepoRecord,
  type SkillView,
} from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { EmptyState } from "../../shared/ui/EmptyState";
import { SearchInput } from "../../shared/ui/SearchInput";
import { StatusPill } from "../../shared/ui/StatusPill";
import { Switch } from "../../shared/ui/Switch";
import controls from "../../shared/ui/Controls.module.scss";
import { puzzleIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import styles from "./SkillsManagementPage.module.scss";

export function SkillRepoPanel({
  repos,
  installedSkills,
  onChanged,
}: {
  repos: SkillRepoRecord[];
  installedSkills: SkillView[];
  onChanged: () => Promise<void>;
}) {
  const message = useMessage();
  const [repoUrl, setRepoUrl] = useState("");
  const [branch, setBranch] = useState("");
  const [adding, setAdding] = useState(false);
  const [loadingCatalog, setLoadingCatalog] = useState(false);
  const [catalog, setCatalog] = useState<DiscoverableRepoSkill[]>([]);
  const [failures, setFailures] = useState<RepoFailure[]>([]);
  const [search, setSearch] = useState("");
  const [installingKey, setInstallingKey] = useState<string | null>(null);
  const [hasLoaded, setHasLoaded] = useState(false);

  const loadCatalog = useCallback(async (force = false) => {
    setLoadingCatalog(true);
    try {
      const result = await api.discoverRepoSkills(force);
      setCatalog(result.skills);
      setFailures(result.failures);
      setHasLoaded(true);
    } catch (cause) {
      message.error(cause);
    } finally {
      setLoadingCatalog(false);
    }
  }, [message]);

  useEffect(() => {
    if (!hasLoaded && repos.some((repo) => repo.enabled)) {
      void loadCatalog(false);
    }
  }, [hasLoaded, loadCatalog, repos]);

  const handleAddRepo = async () => {
    const trimmed = repoUrl.trim();
    if (!trimmed) return;
    setAdding(true);
    try {
      await api.addSkillRepo(trimmed, branch.trim() || undefined);
      setRepoUrl("");
      setBranch("");
      await onChanged();
      message(t("已添加仓库"));
      await loadCatalog(true);
    } catch (cause) {
      message.error(cause);
    } finally {
      setAdding(false);
    }
  };

  const handleToggleRepo = async (repo: SkillRepoRecord, enabled: boolean) => {
    try {
      await api.toggleSkillRepo(repo.host, repo.owner, repo.name, enabled);
      await onChanged();
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleRemoveRepo = async (repo: SkillRepoRecord) => {
    try {
      await api.removeSkillRepo(repo.host, repo.owner, repo.name);
      await onChanged();
      setCatalog((prev) =>
        prev.filter((item) => !(item.repo_host === repo.host && item.repo_owner === repo.owner && item.repo_name === repo.name)),
      );
      message(t("已移除仓库"));
    } catch (cause) {
      message.error(cause);
    }
  };

  const handleInstall = async (skill: DiscoverableRepoSkill) => {
    setInstallingKey(skill.key);
    try {
      await api.installRepoSkill({
        host: skill.repo_host,
        owner: skill.repo_owner,
        name: skill.repo_name,
        branch: skill.repo_branch,
        repo_path: skill.repo_path,
        directory: skill.directory,
      });
      await onChanged();
      message(t("已安装 Skill：{name}", { name: skill.name }));
    } catch (cause) {
      message.error(cause);
    } finally {
      setInstallingKey(null);
    }
  };

  const installedDirs = useMemo(
    () => new Set(installedSkills.map((skill) => skill.directory)),
    [installedSkills],
  );

  const query = search.trim().toLowerCase();
  const visibleCatalog = useMemo(() => {
    if (!query) return catalog;
    return catalog.filter((item) =>
      [item.name, item.directory, item.description ?? "", `${item.repo_owner}/${item.repo_name}`]
        .some((field) => field.toLowerCase().includes(query)),
    );
  }, [catalog, query]);

  return (
    <div className={styles.page}>
      <Card className={styles.repoAddCard}>
        <div className={styles.repoAddRow}>
          <input
            className={`${styles.input} ${styles.repoUrlInput}`}
            value={repoUrl}
            placeholder={t("输入 owner/repo 或 GitHub / GitLab 仓库地址")}
            onChange={(event) => setRepoUrl(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void handleAddRepo();
            }}
          />
          <input
            className={`${styles.input} ${styles.repoBranchInput}`}
            value={branch}
            placeholder={t("分支（可选）")}
            onChange={(event) => setBranch(event.target.value)}
          />
          <Button variant="primary" size="small" disabled={adding || !repoUrl.trim()} onClick={() => void handleAddRepo()}>
            <Plus size={14} strokeWidth={2.2} />
            {t("添加仓库")}
          </Button>
          <Button size="small" disabled={loadingCatalog} onClick={() => void loadCatalog(true)}>
            <RefreshCw size={13} strokeWidth={2} className={loadingCatalog ? controls.spin : undefined} />
            {t("刷新目录")}
          </Button>
        </div>
        <span className={styles.hint}>
          {t("仓库目录本地缓存 30 分钟；刷新时先校验提交版本，未更新自动跳过下载。安装后保存在 ~/.byok/skills。")}
        </span>
      </Card>

      {repos.length > 0 && (
        <div className={styles.repoList}>
          {repos.map((repo) => (
            <div key={`${repo.host}/${repo.owner}/${repo.name}`} className={styles.repoItem}>
              <div className={styles.repoMeta}>
                <strong>{`${repo.owner}/${repo.name}`}</strong>
                <span>{`${repo.host} · ${repo.branch}`}</span>
              </div>
              <div className={styles.repoActions}>
                <Switch
                  checked={repo.enabled}
                  label={repo.enabled ? t("启用") : t("停用")}
                  onChange={(next) => void handleToggleRepo(repo, next)}
                />
                <button
                  type="button"
                  className={`${controls.iconButton} ${controls.danger}`}
                  aria-label={t("删除仓库")}
                  onClick={() => void handleRemoveRepo(repo)}
                >
                  <Trash2 size={14} strokeWidth={1.9} />
                </button>
              </div>
            </div>
          ))}
        </div>
      )}

      {failures.length > 0 && (
        <div className={styles.warningList} role="alert">
          {failures.map((f) => (
            <span key={`${f.host}/${f.owner}/${f.name}`}>
              {t("读取仓库 {repo} 失败：{error}", { repo: `${f.owner}/${f.name}`, error: f.error })}
            </span>
          ))}
        </div>
      )}

      <div className={styles.toolbarRow}>
        <SearchInput
          className={styles.search}
          value={search}
          onValueChange={setSearch}
          ariaLabel={t("搜索仓库 Skill")}
          placeholder={t("搜索仓库中的 Skill…")}
        />
        <span className={styles.hint}>
          {loadingCatalog ? t("正在拉取仓库目录…") : t("共 {count} 个可安装 Skill", { count: visibleCatalog.length })}
        </span>
      </div>

      {!loadingCatalog && visibleCatalog.length === 0 ? (
        <EmptyState
          icon={puzzleIcon}
          title={query ? t("没有匹配的仓库 Skill") : t("暂未发现可安装的 Skill")}
          description={query ? t("换个关键词再试。") : t("请确认至少启用了一个包含 SKILL.md 的仓库，并点击「刷新目录」。")}
        />
      ) : (
        <div className={styles.catalogGrid}>
          {visibleCatalog.map((item) => {
            const installed = installedDirs.has(item.directory);
            const busy = installingKey === item.key;
            return (
              <Card key={item.key} className={styles.catalogCard}>
                <div className={styles.catalogHead}>
                  <strong title={item.name}>{item.name}</strong>
                  {installed && <StatusPill tone="ok">{t("已安装")}</StatusPill>}
                </div>
                <span className={styles.catalogRepo} title={`${item.repo_owner}/${item.repo_name}/${item.repo_path}`}>
                  {`${item.repo_owner}/${item.repo_name}`}
                </span>
                <p className={styles.catalogDesc}>{item.description || item.directory}</p>
                <div className={styles.catalogFoot}>
                  {item.readme_url ? (
                    <button
                      type="button"
                      className={controls.iconButton}
                      aria-label={t("查看源码")}
                      onClick={() => void api.openExternalUrl(item.readme_url!)}
                    >
                      <ExternalLink size={14} strokeWidth={1.9} />
                    </button>
                  ) : <span />}
                  <Button
                    size="small"
                    variant={installed ? "secondary" : "primary"}
                    disabled={busy}
                    onClick={() => void handleInstall(item)}
                  >
                    <Download size={13} strokeWidth={2} />
                    {busy ? t("安装中…") : installed ? t("重新安装") : t("安装")}
                  </Button>
                </div>
              </Card>
            );
          })}
        </div>
      )}
    </div>
  );
}
