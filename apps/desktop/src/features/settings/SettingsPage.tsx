import { useEffect, useState, type ReactNode } from "react";
import { useNavigate, useSearchParams } from "react-router-dom";
import { PageContent } from "../../shell/layout/PageContent";
import { PageActions } from "../../shell/PageActions";
import { setLocalePreference, useI18n, type LocalePreference } from "../../i18n/store";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { themeOptions, transitionOriginFromEvent } from "../../shared/theme/theme";
import { Button } from "../../shared/ui/Button";
import { PageTitle } from "../../shared/ui/PageTitle";
import { SearchInput } from "../../shared/ui/SearchInput";
import { Select } from "../../shared/ui/Select";
import { Switch } from "../../shared/ui/Switch";
import { TitledCard } from "../../shared/ui/TitledCard";
import { ScrollableContent } from "../../shared/virtual/ScrollableContent";
import { AppLifecycleSettingsCard } from "./AppLifecycleSettingsCard";
import { CompactionSettingsCard } from "./CompactionSettingsCard";
import { DiagnosticsCard } from "./DiagnosticsCard";
import { ExternalApiSettingsCard } from "./ExternalApiSettingsCard";
import { HarnessHealthCard } from "./HarnessHealthCard";
import { NetworkSettingsCard } from "./NetworkSettingsCard";
import { PortSettingsCard } from "./PortSettingsCard";
import { StorageSettingsCard } from "./StorageSettingsCard";
import { useAvailableUpdate } from "./startupUpdateCheck";
import { UpdateCard } from "./UpdateCard";
import { VisionSettingsCard } from "./VisionSettingsCard";
import { settingsDestinations, settingsSections, visibleSettingsItems, visibleSettingsSections, type SettingsItemId } from "./settingsNavigation";
import styles from "./SettingsPage.module.scss";

export function SettingsPage() {
  const { detailed, developerMode, revealApiKeys, showCursorModelBadges, theme } = useAppStore();
  const { preference } = useI18n();
  const availableUpdate = useAvailableUpdate();
  const navigate = useNavigate();
  const [params, setParams] = useSearchParams();
  const [saving, setSaving] = useState<"recording" | "developer" | "revealKeys" | "cursorBadges" | null>(null);
  const [status, setStatus] = useState<string | null>(null);
  const sections = settingsSections(developerMode);
  const selected = sections.find(section => section.id === params.get("section"))?.id ?? "general";
  const urlQuery = params.get("q") ?? "";
  // 设置筛选由本地状态驱动即时过滤，避免每次击键改写 URL Hash 引起路由上下文与输入框 IME 中断。
  const [query, setQuery] = useState(urlQuery);
  useEffect(() => {
    setQuery(urlQuery);
  }, [urlQuery]);
  const shown = visibleSettingsSections(sections, selected, query);
  // 取数的卡片用这个集合决定要不要发请求（卡片本身仍然挂着，草稿不丢）。
  const visibleItems = visibleSettingsItems(sections, selected, query);
  const select = (section: string) => {
    setQuery("");
    setParams({ section }, { replace: true });
  };
  const clearQuery = () => {
    setQuery("");
    if (params.has("q")) setParams({ section: selected }, { replace: true });
  };
  const updateRecording = async (enabled: boolean) => {
    setSaving("recording");
    await appStore.updateDetailed(enabled);
    setSaving(null);
  };
  const updateDeveloper = async (enabled: boolean) => {
    setSaving("developer");
    if (await appStore.updateDeveloperMode(enabled)) setStatus(t("已保存，日志级别修改需重启软件。"));
    setSaving(null);
  };
  const updateRevealKeys = async (enabled: boolean) => {
    setSaving("revealKeys");
    await appStore.updateRevealApiKeys(enabled);
    setSaving(null);
  };
  const updateCursorBadges = async (enabled: boolean) => {
    setSaving("cursorBadges");
    await appStore.updateShowCursorModelBadges(enabled);
    setSaving(null);
  };
  const items: Record<SettingsItemId, ReactNode> = {
    appearance: <TitledCard title={t("外观与语言")}>
      <div className={styles.settingRow}>
        <strong>{t("界面语言")}</strong>
        <div className={styles.languageControl}><Select value={preference} ariaLabel={t("界面语言")} options={[
          { value: "system", label: t("跟随系统") }, { value: "zh-CN", label: "简体中文" }, { value: "en-US", label: "English" }, { value: "ru-RU", label: "Русский" },
        ]} onChange={value => setLocalePreference(value as LocalePreference)} /></div>
      </div>
      <div className={styles.settingRow}>
        <strong>{t("主题")}</strong>
        <div className={styles.themeOptions}>{themeOptions.map(({ id }) => <button type="button" key={id} className={styles.themeOption} aria-pressed={theme === id} onClick={(event) => appStore.selectTheme(id, transitionOriginFromEvent(event))}>
          <span className={styles.themeSwatch} data-theme-id={id} aria-hidden="true" />
          <span className={styles.themeLabel}>{id === "midnight" ? t("午夜靛蓝") : id === "default-dark" ? t("默认暗色") : t("默认亮色")}</span>
        </button>)}</div>
      </div>
    </TitledCard>,
    app: <AppLifecycleSettingsCard />,
    "api-keys": <TitledCard title={t("API Key 显示")}>
      <div className={styles.settingRow}>
        <div><strong>{t("显示已保存的 API Key")}</strong><small>{t("开启后编辑模型时会预填已保存的密钥，可点眼睛查看；关闭时只显示是否已配置。")}</small></div>
        <Switch checked={revealApiKeys} disabled={saving !== null} label={t("显示已保存的 API Key")} onChange={value => void updateRevealKeys(value)} />
      </div>
    </TitledCard>,
    "cursor-badges": <TitledCard title={t("Grok Build 模型标签")}>
      <div className={styles.settingRow}>
        <div><strong>{t("在模型选择器显示分组标签")}</strong><small>{t("开启后会在模型下拉列表中附带分组名、接口域名或插件名，便于区分不同来源的同名模型；关闭后只显示模型名称。切换后在客户端刷新模型列表或重启生效。")}</small></div>
        <Switch checked={showCursorModelBadges} disabled={saving !== null} label={t("在模型选择器显示分组标签")} onChange={value => void updateCursorBadges(value)} />
      </div>
    </TitledCard>,
    vision: <VisionSettingsCard visible={visibleItems.has("vision")} />,
    proxy: <NetworkSettingsCard visible={visibleItems.has("proxy")} />,
    "external-api": <ExternalApiSettingsCard visible={visibleItems.has("external-api")} />,
    recording: <TitledCard title={t("调用记录")}>
      <div className={styles.settingRow}>
        <div><strong>{t("保存请求与响应")}</strong><small>{t("可能包含对话及敏感内容，并增加磁盘占用。关闭时只保存时间、状态与用量。")}</small></div>
        <Switch checked={detailed} disabled={saving !== null} label={t("保存请求与响应")} onChange={value => void updateRecording(value)} />
      </div>
    </TitledCard>,
    compaction: <CompactionSettingsCard visible={visibleItems.has("compaction")} />,
    storage: <StorageSettingsCard visible={visibleItems.has("storage")} />,
    developer: <TitledCard title={t("开发者模式")}>
      <div className={styles.settingRow}>
        <div><strong>{t("显示开发者信息")}</strong><small>{t("显示内部标识、协议字段和端口设置；详细日志需重启后生效。")}</small></div>
        <Switch checked={developerMode} disabled={saving !== null} label={t("开发者模式")} onChange={value => void updateDeveloper(value)} />
      </div>
      {status && <div className={styles.inlineStatus} role="status">{status}</div>}
    </TitledCard>,
    "harness-health": <HarnessHealthCard visible={visibleItems.has("harness-health")} />,
    ports: <PortSettingsCard />,
    diagnostics: <DiagnosticsCard visible={visibleItems.has("diagnostics")} />,
    update: <UpdateCard />,
  };
  const destinations = settingsDestinations(query);

  const content = <div className={styles.page}>
    <nav className={styles.categories} aria-label={t("设置分类")}>
      {sections.map(section => {
        const hasUpdate = section.id === "about" && Boolean(availableUpdate);
        const label = hasUpdate && availableUpdate
          ? t("关于与更新 · 发现新版本 {version}", { version: availableUpdate.version })
          : section.label;
        return <button
          type="button"
          key={section.id}
          className={styles.category}
          aria-current={!query && selected === section.id ? "page" : undefined}
          aria-label={hasUpdate ? label : undefined}
          title={hasUpdate ? label : undefined}
          onClick={() => select(section.id)}
        >
          {section.label}
          {hasUpdate && <span className={styles.categoryDot} aria-hidden="true" />}
        </button>;
      })}
    </nav>
    <ScrollableContent className={styles.content} contentClassName={styles.contentInner} resetKey={`${selected}|${query}`}>
      {/* 卡片全部保持挂载（草稿、折叠、编辑态在切分区与搜索时不丢），隐藏的区域不可见也不可聚焦。
          但取数的卡片只在被显示时才拉数据：靠 `hidden` 挡不住副作用，以前一进设置页就替五个
          分区里所有卡片各发一轮请求。 */}
      {sections.map(section => <section key={section.id} hidden={!shown.some(item => item.id === section.id)} className={styles.cards} aria-label={section.label}>
        {query.trim() && <h2 className={styles.resultsHeading}>{section.label}</h2>}
        {section.id === "usage" && !query.trim() && <div className={styles.movedBanner}>
          <div>
            <strong>{t("模型定价与用量同步已移至「计价」页面")}</strong>
            <small>{t("可从底部导航栏「计价」入口直接管理模型单价与外部工具用量同步来源。")}</small>
          </div>
          <div className={styles.movedBannerActions}>
            <Button size="small" onClick={() => void navigate("/pricing?tab=pricing")}>{t("模型定价")}</Button>
            <Button size="small" onClick={() => void navigate("/pricing?tab=sources")}>{t("用量同步")}</Button>
          </div>
        </div>}
        {section.items.map(item => <div key={item.id} hidden={!visibleItems.has(item.id)}>{items[item.id]}</div>)}
      </section>)}
      {destinations.map(item => <div key={item.label} className={styles.settingRow}><strong>{item.label}</strong><Button size="small" onClick={() => void navigate(item.path)}>{t("打开对应页面")}</Button></div>)}
      {shown.length === 0 && destinations.length === 0 && <div className={styles.empty}><strong>{t("没有匹配的设置")}</strong><Button size="small" onClick={clearQuery}>{t("清除筛选")}</Button></div>}
    </ScrollableContent>
  </div>;
  return <>
    <PageActions><SearchInput className={styles.search} value={query} ariaLabel={t("搜索设置")} placeholder={t("搜索设置…")} onValueChange={setQuery} /></PageActions>
    <PageContent fixed title={<PageTitle title={t("设置")} />} contentClassName={styles.pageContent} sections={[{ key: "settings", estimatedHeight: 720, content }]} />
  </>;
}
