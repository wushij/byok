import { useEffect, useId, type KeyboardEvent } from "react";
import { useSearchParams } from "react-router-dom";
import { PageContent } from "../../shell/layout/PageContent";
import { PageTitle } from "../../shared/ui/PageTitle";
import { ScrollableContent } from "../../shared/virtual/ScrollableContent";
import { ExternalUsageSettingsCard } from "../settings/ExternalUsageSettingsCard";
import { PricingSettingsCard } from "../settings/PricingSettingsCard";
import styles from "./PricingPage.module.scss";

type PricingTabId = "pricing" | "sources";

const LAST_TAB_STORAGE_KEY = "byok.pricing.activeTab";

function normalizeTab(raw: string | null | undefined): PricingTabId | null {
  if (raw === "pricing" || raw === "sources") return raw;
  return null;
}

function readRememberedTab(): PricingTabId {
  try {
    return normalizeTab(window.localStorage.getItem(LAST_TAB_STORAGE_KEY)) ?? "pricing";
  } catch {
    return "pricing";
  }
}

export function PricingPage() {
  const [params, setParams] = useSearchParams();
  const tabsId = useId();
  const urlTab = normalizeTab(params.get("tab"));
  // 以 URL ?tab= 为唯一真相源，避免 activeTab 本地状态与 urlTab 在异步更新帧里互相覆盖导致页签来回闪烁。
  const activeTab: PricingTabId = urlTab ?? readRememberedTab();

  // 外部深链（例如首页未定价提示、设置页跳转、命令面板）传入 ?tab= 时同步更新记忆值。
  useEffect(() => {
    if (!urlTab) return;
    try {
      window.localStorage.setItem(LAST_TAB_STORAGE_KEY, urlTab);
    } catch {
      /* 忽略无痕模式或受限环境下的写入失败 */
    }
  }, [urlTab]);

  const selectTab = (next: PricingTabId) => {
    try {
      window.localStorage.setItem(LAST_TAB_STORAGE_KEY, next);
    } catch {
      /* 忽略无痕模式或受限环境下的写入失败 */
    }
    setParams({ tab: next }, { replace: true });
  };

  const tabs: Array<{ id: PricingTabId; label: string }> = [
    { id: "pricing", label: t("模型定价") },
    { id: "sources", label: t("用量同步") },
  ];

  const onTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const offset = event.key === "ArrowRight" ? 1 : -1;
    const nextIndex = (index + offset + tabs.length) % tabs.length;
    selectTab(tabs[nextIndex].id);
    event.currentTarget.parentElement
      ?.querySelectorAll<HTMLButtonElement>('[role="tab"]')[nextIndex]
      ?.focus();
  };

  const content = (
    <div className={styles.page}>
      <div className={styles.tabBar} role="tablist" aria-label={t("计价分类")}>
        {tabs.map((tab, index) => {
          const selected = activeTab === tab.id;
          return (
            <button
              key={tab.id}
              id={`${tabsId}-tab-${tab.id}`}
              type="button"
              role="tab"
              className={styles.tab}
              aria-selected={selected}
              aria-controls={`${tabsId}-panel-${tab.id}`}
              tabIndex={selected ? 0 : -1}
              onClick={() => selectTab(tab.id)}
              onKeyDown={(event) => onTabKeyDown(event, index)}
            >
              {tab.label}
            </button>
          );
        })}
      </div>
      <ScrollableContent className={styles.content} contentClassName={styles.contentInner} resetKey={activeTab}>
        {/* 两个面板保持挂载，切换页签不丢搜索词、编辑草稿或展开状态；用量同步卡片通过 visible 控制取数。 */}
        <section
          id={`${tabsId}-panel-pricing`}
          role="tabpanel"
          aria-labelledby={`${tabsId}-tab-pricing`}
          hidden={activeTab !== "pricing"}
        >
          <PricingSettingsCard />
        </section>
        <section
          id={`${tabsId}-panel-sources`}
          role="tabpanel"
          aria-labelledby={`${tabsId}-tab-sources`}
          hidden={activeTab !== "sources"}
        >
          <ExternalUsageSettingsCard visible={activeTab === "sources"} />
        </section>
      </ScrollableContent>
    </div>
  );

  return (
    <PageContent
      fixed
      title={<PageTitle title={t("计价")} meta={t("管理模型单价规则与外部工具用量同步来源")} />}
      contentClassName={styles.pageContent}
      sections={[{ key: "pricing", estimatedHeight: 720, content }]}
    />
  );
}
