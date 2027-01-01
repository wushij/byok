import { Download, ExternalLink, Search } from "lucide-react";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  api,
  type SkillsShItem,
  type SkillView,
} from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { EmptyState } from "../../shared/ui/EmptyState";
import { SearchInput } from "../../shared/ui/SearchInput";
import { StatusPill } from "../../shared/ui/StatusPill";
import controls from "../../shared/ui/Controls.module.scss";
import { puzzleIcon } from "../../shared/ui/icons";
import { useMessage } from "../../shared/ui/message";
import { formatCompactInteger } from "../../shared/utils/numberFormat";
import styles from "./SkillsManagementPage.module.scss";

const POPULAR_QUERIES = [
  "claude",
  "react",
  "vue",
  "python",
  "rust",
  "frontend",
  "testing",
  "mcp",
  "agent",
  "git",
] as const;

const DEFAULT_QUERY = "claude";
const DEBOUNCE_MS = 350;

export function SkillsShPanel({
  installedSkills,
  onChanged,
}: {
  installedSkills: SkillView[];
  onChanged: () => Promise<void>;
}) {
  const message = useMessage();
  const [query, setQuery] = useState(DEFAULT_QUERY);
  const [items, setItems] = useState<SkillsShItem[]>([]);
  const [loading, setLoading] = useState(false);
  const [errorText, setErrorText] = useState<string | null>(null);
  const [hasSearched, setHasSearched] = useState(false);
  const [installingKey, setInstallingKey] = useState<string | null>(null);
  const requestSeqRef = useRef(0);
  const abortRef = useRef<AbortController | null>(null);

  const runSearch = useCallback(async (rawQuery: string) => {
    const trimmed = rawQuery.trim();
    abortRef.current?.abort();
    if (!trimmed) {
      setItems([]);
      setErrorText(null);
      setLoading(false);
      setHasSearched(true);
      return;
    }

    const seq = ++requestSeqRef.current;
    const controller = new AbortController();
    abortRef.current = controller;
    setLoading(true);
    setErrorText(null);
    try {
      const result = await api.searchSkillsSh(trimmed, 40, controller.signal);
      if (seq !== requestSeqRef.current) return;
      setItems(result.skills);
      setHasSearched(true);
    } catch (cause) {
      if (controller.signal.aborted || seq !== requestSeqRef.current) return;
      const text = cause instanceof Error ? cause.message : String(cause);
      setErrorText(text);
      setHasSearched(true);
    } finally {
      if (seq === requestSeqRef.current) setLoading(false);
    }
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      void runSearch(query);
    }, hasSearched ? DEBOUNCE_MS : 0);
    return () => {
      window.clearTimeout(timer);
    };
  }, [query, hasSearched, runSearch]);

  useEffect(() => {
    return () => {
      abortRef.current?.abort();
    };
  }, []);

  const handleInstall = async (skill: SkillsShItem) => {
    setInstallingKey(skill.key);
    try {
      await api.installRepoSkill({
        host: skill.repo_host,
        owner: skill.repo_owner,
        name: skill.repo_name,
        branch: skill.repo_branch,
        repo_path: "",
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

  return (
    <div className={styles.page}>
      <Card className={styles.repoAddCard}>
        <div className={styles.repoAddRow}>
          <SearchInput
            className={styles.searchGrow}
            value={query}
            onValueChange={setQuery}
            ariaLabel={t("搜索 skills.sh 公共目录")}
            placeholder={t("输入关键词搜索 skills.sh 全网热门 Skill…")}
          />
          <Button
            variant="primary"
            size="small"
            disabled={loading || !query.trim()}
            onClick={() => void runSearch(query)}
          >
            <Search size={13} strokeWidth={2.2} />
            {t("搜索")}
          </Button>
        </div>
        <div className={styles.hotTagsRow}>
          <span className={styles.hint}>{t("热门关键词：")}</span>
          {POPULAR_QUERIES.map((tag) => (
            <button
              key={tag}
              type="button"
              className={styles.hotTag}
              data-active={query.trim().toLowerCase() === tag || undefined}
              onClick={() => setQuery(tag)}
            >
              {tag}
            </button>
          ))}
        </div>
        <span className={styles.hint}>
          {t("检索结果来自 skills.sh 公开 API（轻量 JSON，后端缓存 5 分钟），仅在点击「安装」时拉取对应 GitHub 仓库。")}
        </span>
      </Card>

      {errorText && (
        <div className={styles.warningList} role="alert">
          <span>{t("搜索 skills.sh 失败：{error}", { error: errorText })}</span>
        </div>
      )}

      <div className={styles.toolbarRow}>
        <span className={styles.hint}>
          {loading
            ? t("正在搜索 skills.sh…")
            : t("共 {count} 个匹配 Skill（按安装量排序）", { count: items.length })}
        </span>
      </div>

      {!loading && hasSearched && items.length === 0 ? (
        <EmptyState
          icon={puzzleIcon}
          title={query.trim() ? t("没有匹配的 Skill") : t("输入关键词开始搜索")}
          description={query.trim() ? t("试试其他英文关键词或点击上方热门标签。") : t("可点击上方热门标签快速浏览高安装量 Skill。")}
        />
      ) : (
        <div className={styles.catalogGrid}>
          {items.map((item) => {
            const installed = installedDirs.has(item.directory);
            const busy = installingKey === item.key;
            return (
              <Card key={item.key} className={styles.catalogCard}>
                <div className={styles.catalogHead}>
                  <strong title={item.name}>{item.name}</strong>
                  {installed ? (
                    <StatusPill tone="ok">{t("已安装")}</StatusPill>
                  ) : (
                    <span className={styles.installCount} title={t("安装次数")}>
                      {t("{count} 安装", { count: formatCompactInteger(item.installs) })}
                    </span>
                  )}
                </div>
                <span className={styles.catalogRepo} title={`${item.repo_owner}/${item.repo_name}/${item.directory}`}>
                  {`${item.repo_owner}/${item.repo_name}`}
                </span>
                <p className={styles.catalogDesc}>
                  {installed
                    ? t("安装次数：{count}", { count: formatCompactInteger(item.installs) })
                    : t("目录标识：{dir}", { dir: item.directory })}
                </p>
                <div className={styles.catalogFoot}>
                  <button
                    type="button"
                    className={controls.iconButton}
                    aria-label={t("查看源码")}
                    onClick={() => void api.openExternalUrl(item.readme_url)}
                  >
                    <ExternalLink size={14} strokeWidth={1.9} />
                  </button>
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
