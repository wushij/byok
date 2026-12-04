import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router-dom";
import { api, type ClaudeDesktopTakeover, type ClaudeSettings, type ClaudeTakeoverConflict } from "../../shared/api";
import { appStore, useAppStore } from "../../shared/store/appStore";
import { Button } from "../../shared/ui/Button";
import { Card } from "../../shared/ui/Card";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { PageTitle } from "../../shared/ui/PageTitle";
import { StatusHero } from "../../shared/ui/StatusHero";
import { StatusPill } from "../../shared/ui/StatusPill";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import { PageContent } from "../../shell/layout/PageContent";
import { ClaudeDesktopTab } from "./ClaudeDesktopTab";
import { ClaudeGatewayCard } from "./ClaudeGatewayCard";
import { HarnessCapabilities } from "../harness/HarnessCapabilities";
import {
  claudeActionGate,
  claudeConnectionView,
  claudeOutstandingSteps,
  claudeTakeoverDescription,
  claudeTakeoverStateLabel,
  claudeTokenRotationGate,
  claudeUndoKept,
} from "./claudeConnectionView";
import { claudeDesktopModelDraft } from "./claudeTakeoverPlan";
import styles from "./ClaudeSettingsPage.module.scss";

type ErrorScope = "gateway" | "desktop";
type BusyAction = "save" | "apply" | "undo" | "rotate";
type Busy = { scope: ErrorScope; action: BusyAction };

/**
 * Claude 接入页：一个本机 Anthropic 网关，一个 Claude Desktop 接管。
 *
 * 网关设置是共享的；Desktop 接管只写它自己的 configLibrary profile。设置与接管状态
 * 分开读：设置是页面的草稿（保存前不影响结论），状态与接管结果由 store 统一刷新。
 */
export function ClaudeSettingsPage() {
  const { models, claudeStatus, claudeTakeover, developerMode } = useAppStore();
  const [saved, setSaved] = useState<ClaudeSettings | null>(null);
  const [draft, setDraft] = useState<ClaudeSettings | null>(null);
  const [desktopModels, setDesktopModels] = useState<string[]>([]);
  const [appliedDesktopModels, setAppliedDesktopModels] = useState<string[]>([]);
  // 撤销不保证全部还原：服务端保留的条目要留在页面上，不能只弹一句「已撤销」。
  const [desktopKept, setDesktopKept] = useState<ClaudeTakeoverConflict[]>([]);
  const [loadError, setLoadError] = useState<unknown>(null);
  const [error, setError] = useState<{ scope: ErrorScope; cause: unknown } | null>(null);
  const [busy, setBusy] = useState<Busy | null>(null);
  const [confirmForce, setConfirmForce] = useState(false);
  const [reloadKey, setReloadKey] = useState(0);
  const desktopInitialized = useRef(false);
  const message = useMessage();
  const navigate = useNavigate();

  useEffect(() => {
    let disposed = false;
    setLoadError(null);
    void api.claudeSettings()
      .then((settings) => {
        if (disposed) return;
        setSaved(settings);
        setDraft(settings);
      })
      .catch((cause) => { if (!disposed) setLoadError(cause); });
    return () => { disposed = true; };
  }, [reloadKey]);

  // Desktop 的模型顺序没有独立持久化字段：只在第一次读到设置时用它初始化，之后
  // 保存网关不会把用户调整过的顺序重置。
  useEffect(() => {
    if (!saved || desktopInitialized.current) return;
    desktopInitialized.current = true;
    const initial = claudeDesktopModelDraft(saved);
    setDesktopModels(initial);
    setAppliedDesktopModels(initial);
  }, [saved]);

  const dirty = Boolean(saved && draft && JSON.stringify(saved) !== JSON.stringify(draft));
  const desktopModelsDirty = JSON.stringify(desktopModels) !== JSON.stringify(appliedDesktopModels);
  // 状态卡的「模型库」说的是 Desktop 接管会用到的模型数：用户选了 3 个就显示 3 个。
  // 网关的 /v1/models 只反映 ClaudeSettings 里配了几个 tier，口径不同，不能拿来当这一格。
  const modelCount = desktopModels.length;
  // 状态卡只列「还没做完的下一步」，与 Codex 页保持同一形状。
  const steps = claudeOutstandingSteps(claudeStatus, claudeTakeover, desktopModels.length, models.length, desktopModelsDirty);
  const desktopState = claudeTakeover?.desktop.state ?? null;

  // Desktop 模型列表的第一项就是默认模型；选定后同步网关的 fallback，保证
  // 客户端的默认模型与网关未知模型回落使用同一个模型。
  const updateDesktopModels = (next: string[]) => {
    setDesktopModels(next);
    if (!draft) return;
    const defaultModelHash = next[0] ?? null;
    setDraft({
      ...draft,
      default_model_hash: draft.default_model_hash === defaultModelHash ? draft.default_model_hash : defaultModelHash,
      desktop_model_hashes: next,
    });
  };
  const view = claudeConnectionView(claudeStatus, claudeTakeover);
  const rotation = claudeTokenRotationGate(claudeTakeover);
  const gate = claudeActionGate({
    settings: saved,
    status: claudeStatus,
    takeover: claudeTakeover,
    dirty,
    desktopModels,
  });

  const run = async (next: Busy, operation: () => Promise<void>) => {
    setBusy(next);
    setError(null);
    try {
      await operation();
      await appStore.refresh();
    } catch (cause) {
      setError({ scope: next.scope, cause });
    } finally {
      setBusy(null);
    }
  };

  const gatewayReady = (settings: ClaudeSettings): ClaudeSettings => {
    const defaultModelHash = desktopModels[0] ?? settings.default_model_hash;
    return {
      ...settings,
      enabled: Boolean(defaultModelHash),
      default_model_hash: defaultModelHash,
      // 保存时把当前 Desktop 列表一并落库：刷新后从这里恢复，而不是只剩默认模型。
      desktop_model_hashes: desktopModels,
    };
  };

  const save = () => {
    if (!draft) return;
    void run({ scope: "gateway", action: "save" }, async () => {
      const next = await api.setClaudeSettings(gatewayReady(draft));
      setSaved(next);
      setDraft(next);
      message(t("Claude 设置已保存"));
    });
  };

  const rotateToken = () => {
    void run({ scope: "gateway", action: "rotate" }, async () => {
      await api.rotateClaudeToken();
      message(t("token 已重新生成"));
    });
  };

  const applyDesktop = () => {
    void run({ scope: "desktop", action: "apply" }, async () => {
      if (draft) {
        const ready = gatewayReady(draft);
        if (!saved || !saved.enabled || ready.default_model_hash !== saved.default_model_hash || dirty) {
          const stored = await api.setClaudeSettings(ready);
          setSaved(stored);
          setDraft(stored);
        }
      }
      await api.applyClaudeDesktop(desktopModels.map((model_hash) => ({ model_hash })));
      setAppliedDesktopModels(desktopModels);
      setDesktopKept([]);
      message(t("Claude 接管已应用，请重新打开 Claude"));
    });
  };

  const undoDesktop = () => {
    void run({ scope: "desktop", action: "undo" }, async () => {
      const status: ClaudeDesktopTakeover = await api.undoClaudeDesktop();
      const kept = claudeUndoKept(status.conflicts);
      setDesktopKept(kept);
      message(kept.length
        ? t("已撤销；保留了 {count} 项接管后的改动", { count: kept.length })
        : t("Claude 接管已撤销"));
    });
  };

  const forceDesktop = () => {
    setConfirmForce(false);
    void run({ scope: "desktop", action: "apply" }, async () => {
      await api.applyClaudeDesktop(desktopModels.map((model_hash) => ({ model_hash })), true);
      setAppliedDesktopModels(desktopModels);
      setDesktopKept([]);
      message(t("已强制接管 Claude，请重新打开 Claude"));
    });
  };

  // Claude Code（CLI 与 VS Code 插件）单独接管：只写 ~/.claude/settings.json 的 env。
  const codeState = claudeTakeover?.code.state ?? "missing";
  const applyCode = () => {
    void run({ scope: "desktop", action: "apply" }, async () => {
      await api.applyClaudeCode(desktopModels.map((model_hash) => ({ model_hash })));
      message(t("Claude Code 接管已应用，请重新打开 Claude Code"));
    });
  };
  const undoCode = () => {
    void run({ scope: "desktop", action: "undo" }, async () => {
      await api.undoClaudeCode();
      message(t("Claude Code 接管已撤销"));
    });
  };

  const primaryAction = (() => {
    if (!draft || !saved) return { label: t("读取中…"), disabled: true, run: () => undefined };
    if (models.length === 0) {
      return { label: t("管理模型"), disabled: false, run: () => void navigate("/models") };
    }
    if (desktopModels.length > 0 && desktopModelsDirty) {
      return {
        label: view.state === "taken-over" ? t("重新应用") : t("应用到 Claude"),
        disabled: busy !== null,
        run: applyDesktop,
      };
    }
    if (dirty) return { label: t("保存"), disabled: busy !== null, run: save };
    if (!saved.enabled || !saved.default_model_hash) {
      return { label: t("保存"), disabled: busy !== null, run: save };
    }
    if (claudeStatus && !claudeStatus.listening) {
      return { label: t("保存"), disabled: busy !== null, run: save };
    }
    if (view.state === "taken-over") {
      return { label: t("查看调用记录"), disabled: false, run: () => void navigate("/calls") };
    }
    if (gate.apply) {
      return { label: t("应用到 Claude"), disabled: busy !== null, run: applyDesktop };
    }
    return { label: t("重新检查"), disabled: busy !== null, run: () => void appStore.refresh() };
  })();

  const copy = (text: string, done: string) => {
    if (!text) return;
    void api.copyCursorText(text)
      .then(() => message(done))
      .catch((cause) => message.error(cause));
  };

  const pageActions = <>
    {claudeTakeover?.desktop.state === "conflict" && <Button size="small" disabled={busy !== null || claudeTakeover.desktop.running} onClick={() => setConfirmForce(true)}>{t("强制接管")}</Button>}
    {gate.undo && <Button
      size="small"
      disabled={busy !== null || gate.undoBlockedReason !== null}
      title={gate.undoBlockedReason ?? undefined}
      onClick={undoDesktop}
    >{t("撤销接管")}</Button>}
    <Button size="small" variant="primary" disabled={primaryAction.disabled} onClick={primaryAction.run}>{primaryAction.label}</Button>
  </>;

  const content = <div className={styles.page}>
    <Card as="section">
      <StatusHero
        connected={view.state === "taken-over"}
        title={view.label}
        description={!claudeStatus
          ? t("正在读取网关状态…")
          : !claudeStatus.enabled
            ? t("网关未启用")
            : !claudeStatus.listening
              ? t("网关还没有监听；检查端口后保存设置。")
              : desktopState === "applied"
                ? t("模型请求已走本机网关。")
                : claudeTakeoverDescription(desktopState)}
        stages={[
          {
            key: "claude",
            label: "Claude Desktop",
            detail: desktopState ? claudeTakeoverStateLabel(desktopState) : t("读取中…"),
            state: desktopState === "applied" ? "up" : desktopState === "conflict" || desktopState === "stale" ? "down" : "unknown",
          },
          {
            key: "gateway",
            label: t("本机网关"),
            detail: claudeStatus?.listening ? t("运行中") : claudeStatus?.enabled ? t("未监听") : t("未启用"),
            state: claudeStatus?.listening ? "up" : "down",
          },
          {
            key: "models",
            label: t("模型库"),
            detail: modelCount ? t("{count} 个模型", { count: modelCount }) : t("还没有模型"),
            state: modelCount ? "up" : "unknown",
          },
        ]}
        steps={steps}
        action={pageActions}
      />
    </Card>
    <ClaudeGatewayCard
      draft={draft}
      status={claudeStatus}
      models={models}
      loadError={loadError}
      writeError={error?.scope === "gateway" ? error.cause : null}
      busy={busy?.scope === "gateway"}
      onChange={setDraft}
      onRetry={() => setReloadKey((key) => key + 1)}
      onCopy={copy}
      onRotate={rotateToken}
      rotating={busy?.scope === "gateway" && busy.action === "rotate"}
      rotateBlockedReason={rotation.reason}
    >
      <div className={styles.desktopSection}>
        <div className={styles.settingsBody}>
          <ClaudeDesktopTab
            draft={draft}
            status={claudeStatus}
            takeover={claudeTakeover?.desktop ?? null}
            models={models}
            desktopModels={desktopModels}
            desktopModelsDirty={desktopModelsDirty}
            gate={gate}
            busy={busy !== null}
            error={error?.scope === "desktop" ? error.cause : null}
            keptAfterUndo={desktopKept}
            onDesktopModelsChange={updateDesktopModels}
            onCopy={copy}
            developerMode={developerMode}
          />
        </div>
      </div>
    </ClaudeGatewayCard>
    <TitledCard
      title="Claude Code"
      description={t("VS Code 插件与 CLI 共用 ~/.claude/settings.json；接管会把模型请求接到本机网关。")}
    >
      <div className={styles.codeRow}>
        <StatusPill tone={codeState === "applied" ? "ok" : codeState === "stale" ? "warn" : "idle"}>
          {codeState === "applied" ? t("已接管") : codeState === "stale" ? t("配置已过期") : t("未接管")}
        </StatusPill>
        <code className={styles.codePath} title={claudeTakeover?.code.settings_path}>{claudeTakeover?.code.settings_path ?? "-"}</code>
        <div className={styles.codeActions}>
          {codeState !== "missing" && <Button size="small" disabled={busy !== null} onClick={undoCode}>{t("撤销接管")}</Button>}
          <Button size="small" variant="primary" disabled={busy !== null || desktopModels.length === 0} onClick={applyCode}>{t("应用到 Claude Code")}</Button>
        </div>
      </div>
    </TitledCard>
    <HarnessCapabilities client="claude" collapsible />
  </div>;

  return <>    <ConfirmDialog
      open={confirmForce}
      destructive
      title={t("强制接管 Claude？")}
      cancelLabel={t("取消")}
      confirmLabel={t("覆盖并接管")}
      busy={busy !== null}
      onCancel={() => setConfirmForce(false)}
      onConfirm={forceDesktop}
    >
      <p>{t("这会覆盖被改动的 Claude 接管 profile，并保留原配置备份；撤销接管时恢复。请先完全退出 Claude。")}</p>
    </ConfirmDialog>
    <PageContent
      title={<PageTitle
        title="Claude"
        status={<StatusPill tone={view.tone}>{view.label}</StatusPill>}
        meta={t("把 Claude 的模型请求接到本机网关")}
      />}
      sections={[{ key: "claude", estimatedHeight: 900, content }]}
    />
  </>;
}
