import { useEffect, useMemo, useRef, useState } from "react";
import KeepAliveRouteOutlet from "keepalive-for-react-router";
import {
  BarChart3,
  Blocks,
  BookOpen,
  Boxes,
  Coins,
  Link2,
  Moon,
  ScrollText,
  Search,
  Server,
  Settings,
  Sparkles,
  Sun,
} from "lucide-react";
import { useLocation } from "react-router-dom";
import { PageLayout } from "./layout/PageLayout";
import controls from "../shared/ui/Controls.module.scss";
import { Icon } from "../shared/ui/Icon";
import { TooltipTrigger } from "../shared/ui/TooltipTrigger";
import { refreshIcon } from "../shared/ui/icons";
import { appStore, useAppStoreSelector } from "../shared/store/appStore";
import { transitionOriginFromEvent } from "../shared/theme/theme";
import { saveUiPreferences, useUiPreferences } from "../shared/store/uiPreferences";
import { desktopPlatform } from "../shared/native/platform";
import { MessageProvider } from "../shared/ui/MessageProvider";
import { useMessage } from "../shared/ui/message";
import styles from "./AppLayout.module.scss";
import { CommandPalette } from "./CommandPalette";
import { FloatingDock, type FloatingDockItem } from "./FloatingDock";
import { harnessClientAt, harnessClients, harnessEntryStatus } from "../features/harness/harnessClients";
import { HarnessTabs } from "../features/harness/HarnessTabs";
import { useAvailableUpdate } from "../features/settings/startupUpdateCheck";
import { useAutoExchangeRate } from "../features/settings/pricing/useAutoExchangeRate";
import { OfflineBanner } from "./OfflineBanner";
import { UpdateNotice } from "./UpdateNotice";
import { PageActionsTarget } from "./PageActions";
import { PageCacheErrorBoundary, PageErrorBoundary } from "./PageErrorBoundary";

// 仅常驻保活高频核心页面，低频页面（模型库、接入详情、MCP/Skills/插件、教程）切走即卸载以降低 WebView 内存占用。
const keptAlivePages = ["/", "/calls", "/pricing", "/settings"];

export function AppLayout() {
  const busy = useAppStoreSelector((state) => state.busy);
  const cursorHarness = useAppStoreSelector((state) => state.cursorHarness);
  const codexStatus = useAppStoreSelector((state) => state.codexStatus);
  const claudeStatus = useAppStoreSelector((state) => state.claudeStatus);
  const claudeTakeover = useAppStoreSelector((state) => state.claudeTakeover);
  const error = useAppStoreSelector((state) => state.error);
  const theme = useAppStoreSelector((state) => state.theme);
  const isMac = desktopPlatform() === "macos";
  const location = useLocation();
  const [leftActionTarget, setLeftActionTarget] = useState<HTMLDivElement | null>(null);
  const [rightActionTarget, setRightActionTarget] = useState<HTMLDivElement | null>(null);
  const pageActionsValue = useMemo(
    () => ({ left: leftActionTarget, right: rightActionTarget }),
    [leftActionTarget, rightActionTarget],
  );
  const [actionRegion, setActionRegion] = useState<HTMLDivElement | null>(null);
  const tutorialRead = useUiPreferences().tutorialRead === true;
  const availableUpdate = useAvailableUpdate();
  useAutoExchangeRate();

  useEffect(() => {
    if (!actionRegion) return;
    const root = document.documentElement;
    const sync = () => {
      const width = Math.ceil(actionRegion.getBoundingClientRect().width);
      root.style.setProperty("--app-title-actions", `${width}px`);
    };
    sync();
    const observer = new ResizeObserver(sync);
    observer.observe(actionRegion);
    return () => {
      observer.disconnect();
      root.style.removeProperty("--app-title-actions");
    };
  }, [actionRegion]);

  const previousError = useRef<string | null>(null);
  const showMessage = useMessage();
  useEffect(() => {
    if (error && error !== previousError.current) showMessage(error, { tone: "error" });
    previousError.current = error;
  }, [error, showMessage]);

  useEffect(() => {
    const sync = () => {
      document.documentElement.toggleAttribute("data-idle", document.hidden || !document.hasFocus());
    };
    sync();
    window.addEventListener("focus", sync);
    window.addEventListener("blur", sync);
    document.addEventListener("visibilitychange", sync);
    return () => {
      window.removeEventListener("focus", sync);
      window.removeEventListener("blur", sync);
      document.removeEventListener("visibilitychange", sync);
      document.documentElement.removeAttribute("data-idle");
    };
  }, []);

  const harnessState = { cursorHarness, codexStatus, claudeStatus, claudeTakeover };
  const harnessEntry = harnessEntryStatus(harnessState);
  const currentClient = harnessClientAt(location.pathname);

  useEffect(() => {
    if (location.pathname !== "/tutorial" || tutorialRead) return;
    void saveUiPreferences({ tutorialRead: true });
  }, [location.pathname, tutorialRead]);

  const isLightTheme = theme === "default-light";
  const toggleTheme = (event?: React.MouseEvent<HTMLButtonElement>) => {
    appStore.selectTheme(isLightTheme ? "midnight" : "default-light", transitionOriginFromEvent(event));
  };

  const dockItems = useMemo<FloatingDockItem[]>(() => [
    {
      id: "overview",
      title: t("概览"),
      icon: <BarChart3 strokeWidth={1.85} />,
      to: "/",
      end: true,
      groupKey: "overview",
      groupLabel: t("总览"),
    },
    {
      id: "calls",
      title: t("调用"),
      icon: <ScrollText strokeWidth={1.85} />,
      to: "/calls",
      groupKey: "overview",
    },
    {
      id: "pricing",
      title: t("计价"),
      icon: <Coins strokeWidth={1.85} />,
      to: "/pricing",
      groupKey: "overview",
    },
    {
      id: "harness",
      title: t("接入"),
      tooltip: harnessEntry ? `${t("接入")} · ${harnessEntry.label}` : t("接入"),
      icon: <Link2 strokeWidth={1.85} />,
      to: currentClient?.path ?? harnessClients[0].path,
      groupKey: "workspace",
      groupLabel: t("接入与模型"),
      badgeTone: harnessEntry && harnessEntry.tone !== "idle"
        ? (harnessEntry.tone as FloatingDockItem["badgeTone"])
        : undefined,
    },
    {
      id: "models",
      title: t("模型库"),
      icon: <Boxes strokeWidth={1.85} />,
      to: "/models",
      groupKey: "workspace",
    },
    {
      id: "mcp",
      title: "MCP",
      icon: <Server strokeWidth={1.85} />,
      to: "/mcp",
      groupKey: "system",
      groupLabel: t("扩展与系统"),
    },
    {
      id: "skills",
      title: "Skills",
      icon: <Sparkles strokeWidth={1.85} />,
      to: "/skills",
      groupKey: "system",
    },
    {
      id: "plugins",
      title: t("插件配置"),
      icon: <Blocks strokeWidth={1.85} />,
      to: "/plugins",
      groupKey: "system",
    },
    {
      id: "settings",
      title: t("系统设置"),
      tooltip: availableUpdate ? t("系统设置 · 发现新版本 {version}", { version: availableUpdate.version }) : t("系统设置"),
      icon: <Settings strokeWidth={1.85} />,
      to: "/settings",
      groupKey: "system",
      badgeTone: availableUpdate ? "accent" : undefined,
    },
    {
      id: "tutorial",
      title: t("使用教程"),
      icon: <BookOpen strokeWidth={1.85} />,
      to: "/tutorial",
      groupKey: "system",
      badgeTone: !tutorialRead ? "warn" : undefined,
    },
    {
      id: "theme",
      title: isLightTheme ? t("切换暗色主题") : t("切换白色主题"),
      icon: isLightTheme
        ? <Moon strokeWidth={1.85} className={styles.themeMoonIcon} />
        : <Sun strokeWidth={1.85} className={styles.themeSunIcon} />,
      onClick: toggleTheme,
      groupKey: "actions",
      groupLabel: t("快捷操作"),
    },
    {
      id: "command-palette",
      title: t("搜索"),
      tooltip: `${t("搜索")} (${isMac ? "⌘K" : "Ctrl K"})`,
      icon: <Search strokeWidth={1.85} />,
      onClick: () => window.dispatchEvent(new Event("byok:open-command-palette")),
      groupKey: "actions",
    },
  ], [availableUpdate, currentClient?.path, harnessEntry, isLightTheme, isMac, tutorialRead]);

  return <PageLayout className={[styles.root, currentClient && styles.harnessModule].filter(Boolean).join(" ")}>
    <CommandPalette />
    <OfflineBanner />
    <MessageProvider />
    <FloatingDock items={dockItems} ariaLabel={t("主菜单")} />
    <UpdateNotice />
    {currentClient && <div className={styles.harnessBar}><HarnessTabs state={harnessState} /></div>}
    <div ref={setActionRegion} className={styles.actionRegion}>
      <div ref={setLeftActionTarget} className={styles.pageActions} />
      {location.pathname !== "/" && <TooltipTrigger label={t("刷新")}><button type="button" className={controls.iconButton} aria-label={t("刷新")} disabled={busy} onClick={() => void appStore.refresh()}>
        <Icon className={busy ? controls.spin : ""} icon={refreshIcon} size="1.1em" />
      </button></TooltipTrigger>}
      <div ref={setRightActionTarget} className={styles.pageActions} />
    </div>
    <main className={styles.content}>
      <PageActionsTarget.Provider value={pageActionsValue}>
        <PageErrorBoundary resetKey={location.pathname}>
          <KeepAliveRouteOutlet
            activeCacheKey={location.pathname}
            include={keptAlivePages}
            // keepalive-for-react 以 `cacheNodes.length > max` 淘汰最久未用页；预留 1 个槽位给
            // 临时切入的非保活页，避免访问低频页时把首页等高频页提前挤出缓存（离开即卸载）。
            max={keptAlivePages.length + 1}
            enableActivity
            errorElement={PageCacheErrorBoundary}
            containerClassName={styles.keepAliveContainer}
            cacheNodeClassName={styles.keepAlivePage}
          />
        </PageErrorBoundary>
      </PageActionsTarget.Provider>
    </main>
  </PageLayout>;
}
