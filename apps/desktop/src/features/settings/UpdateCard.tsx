import { useEffect, useMemo, useRef, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import type { Update } from "@tauri-apps/plugin-updater";
import { ExternalLink, Sparkles } from "lucide-react";
import { useI18n } from "../../i18n/store";
import { api, type AppInfo } from "../../shared/api";
import { clearUpdaterExit, hasNativeAppLifecycle, prepareUpdaterExit } from "../../shared/native/appLifecycle";
import { desktopPlatform } from "../../shared/native/platform";
import { Button } from "../../shared/ui/Button";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { TitledCard } from "../../shared/ui/TitledCard";
import { forgetPendingUpdate, rememberPendingUpdate, usePendingUpdateOutcome } from "./pendingUpdate";
import { reportAvailableUpdate, useAvailableUpdate } from "./startupUpdateCheck";
import { NOT_APPLIED, classifyUpdateFailure, describeUpdateFailure, type UpdateFailure } from "./updateFailure";
import {
  WHATS_NEW_ENTRIES,
  entriesUpTo,
  parseReleaseNotes,
  releaseTagUrl,
  resolveWhatsNewText,
  whatsNewTypeLabel,
} from "./whatsNew";
import { WhatsNewDialog } from "./WhatsNewDialog";
import styles from "./UpdateCard.module.scss";

const RELEASES_PAGE_URL = "https://github.com/wushij/byok/releases/latest";

type UpdatePhase =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "up-to-date" }
  | { kind: "available"; version: string; notes?: string }
  | { kind: "downloading"; version: string; downloaded: number; total?: number }
  | { kind: "installing"; version: string }
  | { kind: "error"; failure: UpdateFailure };

/**
 * 版本行的显示值。预览环境没有桌面壳，服务端只能报 unknown；那不是读取失败，
 * 而是「当前跑的是前端预览」，所以要单独说明，不能把两种情况混成一个词。
 */
export function versionLabel(version: string | null, native: boolean, readError: string | null): string {
  if (version === null) return readError ? t("读取失败") : t("读取中…");
  return version === "unknown" && !native ? t("开发预览") : version;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024 * 1024) return `${Math.max(1, Math.round(bytes / 1024))} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

/**
 * 版本展示与在线更新卡片。
 *
 * 原生桌面壳内通过 Tauri Updater 校验 `latest.json` 与 `.sig` 签名；
 * 浏览器预览环境仅展示版本信息与手动下载入口。
 */
export function UpdateCard() {
  const { locale } = useI18n();
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const [phase, setPhase] = useState<UpdatePhase>({ kind: "idle" });
  const [confirmOpen, setConfirmOpen] = useState(false);
  const [whatsNewOpen, setWhatsNewOpen] = useState(false);
  const pendingUpdateRef = useRef<Update | null>(null);
  const inFlightInstallRef = useRef(false);
  const checkRequestIdRef = useRef(0);
  const lastApply = usePendingUpdateOutcome();
  const availableUpdate = useAvailableUpdate();

  const releasePendingUpdate = () => {
    const update = pendingUpdateRef.current;
    pendingUpdateRef.current = null;
    if (update) void update.close().catch(() => {});
  };

  useEffect(() => {
    return () => {
      // 仅在空闲时释放句柄；<KeepAliveRouteOutlet enableActivity> 切走页面会触发 cleanup，
      // 不能在下载/安装途中关闭句柄或中断流程。
      if (!inFlightInstallRef.current) {
        releasePendingUpdate();
      }
    };
  }, []);

  // 原生壳的版本以运行时为准且与 appInfo() 并行读取，避免加载期间版本停留在 null。
  useEffect(() => {
    let cancelled = false;
    const isNative = hasNativeAppLifecycle();
    let runtimeVersion: string | null = null;
    if (isNative) {
      void getVersion()
        .then((value) => {
          if (cancelled) return;
          runtimeVersion = value;
          setVersion(value);
        })
        .catch((cause) => {
          if (!cancelled) setReadError(String(cause));
        });
    }
    void api.appInfo()
      .then((loaded) => {
        if (cancelled) return;
        setInfo(loaded);
        if (!runtimeVersion) {
          setVersion(loaded.version ?? null);
        }
      })
      .catch((cause) => {
        if (!cancelled) setReadError(String(cause));
      });
    return () => { cancelled = true; };
  }, []);

  const native = hasNativeAppLifecycle();
  const shown = versionLabel(version, native, readError);
  const busy = phase.kind === "checking" || phase.kind === "downloading" || phase.kind === "installing";

  const checkForUpdate = async () => {
    if (!native || busy || inFlightInstallRef.current) return;
    releasePendingUpdate();
    const requestId = ++checkRequestIdRef.current;
    setPhase({ kind: "checking" });
    try {
      // 动态加载避免非桌面环境与 Node 单测直接导入 Tauri 更新插件。
      const { check } = await import("@tauri-apps/plugin-updater");
      const update = await check();
      // KeepAlive Activity 切走页面时仍允许更新保留树中的状态，仅用 requestId 丢弃过期结果。
      if (requestId !== checkRequestIdRef.current) {
        if (update) void update.close().catch(() => {});
        return;
      }
      if (!update) {
        reportAvailableUpdate(null);
        setPhase({ kind: "up-to-date" });
        return;
      }
      pendingUpdateRef.current = update;
      const notes = update.body?.trim() || undefined;
      reportAvailableUpdate({
        version: update.version,
        notes,
        currentVersion: update.currentVersion,
      });
      setPhase({
        kind: "available",
        version: update.version,
        notes,
      });
    } catch (cause) {
      if (requestId !== checkRequestIdRef.current) return;
      setPhase({ kind: "error", failure: classifyUpdateFailure(cause) });
    }
  };

  const installUpdate = async () => {
    if (!native || busy || inFlightInstallRef.current) return;
    inFlightInstallRef.current = true;
    let update = pendingUpdateRef.current;
    let preparedExit = false;
    const isWindows = desktopPlatform() === "windows";
    try {
      if (!update) {
        setPhase({ kind: "checking" });
        const { check } = await import("@tauri-apps/plugin-updater");
        update = await check();
        if (!update) {
          reportAvailableUpdate(null);
          setPhase({ kind: "up-to-date" });
          return;
        }
        pendingUpdateRef.current = update;
        reportAvailableUpdate({
          version: update.version,
          notes: update.body?.trim() || undefined,
          currentVersion: update.currentVersion,
        });
      }
      const fromVersion = version ?? update.currentVersion;
      const toVersion = update.version;
      let downloaded = 0;
      let total: number | undefined;
      setPhase({ kind: "downloading", version: toVersion, downloaded: 0 });
      await update.download((event) => {
        if (event.event === "Started") {
          total = event.data.contentLength;
          downloaded = 0;
          setPhase({ kind: "downloading", version: toVersion, downloaded, total });
        } else if (event.event === "Progress") {
          downloaded += event.data.chunkLength;
          setPhase({ kind: "downloading", version: toVersion, downloaded, total });
        }
      });
      setPhase({ kind: "installing", version: toVersion });
      // Windows 上 install() 启动安装器后会直接 exit(0)，先写入目标版本供下次启动复核，
      // 再通知桌面壳写入优雅退出标记并刷新日志，防止收尾助手误判强杀撤回接管配置。
      await rememberPendingUpdate(fromVersion, toVersion);
      if (isWindows) {
        await prepareUpdaterExit();
        preparedExit = true;
      }
      await update.install();
      releasePendingUpdate();
      if (!isWindows) {
        const { relaunch } = await import("@tauri-apps/plugin-process");
        await relaunch();
      }
    } catch (cause) {
      if (preparedExit) {
        await clearUpdaterExit().catch(() => {});
      }
      await forgetPendingUpdate();
      releasePendingUpdate();
      setPhase({ kind: "error", failure: classifyUpdateFailure(cause) });
    } finally {
      inFlightInstallRef.current = false;
    }
  };

  const openReleasesPage = () => {
    void api.openExternalUrl(RELEASES_PAGE_URL).catch(() => {});
  };

  const openFullChangelog = () => {
    void api.openExternalUrl(releaseTagUrl()).catch(() => {});
  };

  const historyEntries = useMemo(
    () => entriesUpTo(WHATS_NEW_ENTRIES, version),
    [version],
  );
  const currentEntry = historyEntries[0] ?? null;

  // 启动静默检查发现新版本时，打开本页直接展示可用版本与更新说明，不必再多点一次检查。
  const viewPhase: UpdatePhase = phase.kind === "idle" && availableUpdate
    ? { kind: "available", version: availableUpdate.version, notes: availableUpdate.notes }
    : phase;

  const parsedRemoteNotes = useMemo(
    () => (viewPhase.kind === "available" ? parseReleaseNotes(viewPhase.notes) : null),
    [viewPhase],
  );

  const percent = viewPhase.kind === "downloading" && viewPhase.total && viewPhase.total > 0
    ? Math.min(100, Math.round((viewPhase.downloaded / viewPhase.total) * 100))
    : null;

  const statusBadge = (() => {
    switch (viewPhase.kind) {
      case "checking":
        return <span className={styles.statusBadge} data-tone="accent">{t("检查中…")}</span>;
      case "available":
        return <span className={styles.statusBadge} data-tone="warn">{t("发现新版本")}</span>;
      case "downloading":
        return <span className={styles.statusBadge} data-tone="accent">{t("正在下载")}</span>;
      case "installing":
        return <span className={styles.statusBadge} data-tone="accent">{t("准备重启")}</span>;
      case "up-to-date":
        return <span className={styles.statusBadge} data-tone="ok">{t("已是最新")}</span>;
      case "error":
        return <span className={styles.statusBadge} data-tone="bad">{t("更新失败")}</span>;
      default:
        return undefined;
    }
  })();

  const headerMeta = (() => {
    if (viewPhase.kind === "downloading" && percent !== null) {
      return <span className={styles.headerMeta}><strong>{percent}%</strong></span>;
    }
    if (viewPhase.kind === "available" || viewPhase.kind === "downloading" || viewPhase.kind === "installing") {
      return <span className={styles.headerMeta}>
        <span>{shown}</span>
        <span className={styles.arrow} aria-hidden="true">→</span>
        <strong>{viewPhase.version}</strong>
      </span>;
    }
    return <span className={styles.headerMeta}>{shown}</span>;
  })();

  const hintText = !native
    ? t("仅桌面版支持应用内自动更新。")
    : viewPhase.kind === "available"
      ? t("下载前自动校验签名，升级会保留全部配置与数据。")
      : viewPhase.kind === "up-to-date"
        ? t("已与 GitHub Latest 校验一致，安装包开启签名保护。")
        : viewPhase.kind === "idle"
          ? t("点击检查更新，安装包会先校验签名再覆盖升级（配置与数据会自动保留）。")
          : "";

  return <TitledCard title={t("软件版本")} badge={statusBadge} action={headerMeta}>
    <div className={styles.metaRows}>
      <div className={styles.metaRow}>
        <strong>{t("当前版本")}</strong>
        <small title={readError ?? undefined}>{shown}</small>
      </div>
      {info && <>
        <div className={styles.metaRow}>
          <strong>{t("可执行文件")}</strong>
          <small title={info.executable_path}>{info.executable_path}</small>
        </div>
        <div className={styles.metaRow}>
          <strong>{t("数据目录")}</strong>
          <small title={info.data_dir}>{info.data_dir}</small>
        </div>
      </>}
    </div>

    <div className={styles.updatePanel}>
      {viewPhase.kind === "available" ? (
        parsedRemoteNotes ? (
          <div className={styles.notesBox}>
            <div className={styles.notesHead}>
              <div className={styles.notesTitleGroup}>
                <span className={styles.notesTitle}>{t("v{version} 更新内容", { version: viewPhase.version })}</span>
                <span className={styles.notesPill}>{t("新版本")}</span>
              </div>
            </div>
            {parsedRemoteNotes.kind === "items" ? (
              <ul className={styles.notesList}>
                {parsedRemoteNotes.items.map((item, index) => (
                  <li key={index} className={styles.notesItem}>
                    <span className={styles.typeTag} data-type={item.type}>
                      {whatsNewTypeLabel(item.type)}
                    </span>
                    <span className={styles.notesItemText}>{item.text}</span>
                  </li>
                ))}
              </ul>
            ) : (
              <p className={`${styles.notesBody} scroll-slim`}>{parsedRemoteNotes.text}</p>
            )}
          </div>
        ) : null
      ) : currentEntry ? (
        <div className={styles.notesBox}>
          <div className={styles.notesHead}>
            <div className={styles.notesTitleGroup}>
              <span className={styles.notesTitle}>{t("v{version} 更新要点", { version: currentEntry.version })}</span>
              <span className={styles.notesPill}>
                {version && version !== "unknown" && currentEntry.version === version ? t("当前") : t("最近")}
              </span>
              {currentEntry.status === "draft" && (
                <span className={styles.notesPill} data-tone="draft">{t("待审核")}</span>
              )}
            </div>
          </div>
          <ul className={styles.notesList}>
            {currentEntry.items.slice(0, 3).map((item, index) => (
              <li key={index} className={styles.notesItem}>
                <span className={styles.typeTag} data-type={item.type}>
                  {whatsNewTypeLabel(item.type)}
                </span>
                <span className={styles.notesItemText}>{resolveWhatsNewText(item, locale)}</span>
              </li>
            ))}
          </ul>
        </div>
      ) : null}

      {(viewPhase.kind === "downloading" || viewPhase.kind === "installing") && (
        <div className={styles.progressBox}>
          <div className={styles.progressHead}>
            <strong>
              {viewPhase.kind === "installing"
                ? t("正在启动安装器并准备重启，请稍候…")
                : t("正在下载 {version} 安装包…", { version: viewPhase.version })}
            </strong>
            <small>
              {viewPhase.kind === "downloading"
                ? viewPhase.total && viewPhase.total > 0
                  ? `${formatBytes(viewPhase.downloaded)} / ${formatBytes(viewPhase.total)}`
                  : formatBytes(viewPhase.downloaded)
                : "100%"}
            </small>
          </div>
          <div
            className={styles.progressTrack}
            role="progressbar"
            aria-label={t("下载进度")}
            aria-valuemin={0}
            aria-valuemax={100}
            aria-valuenow={viewPhase.kind === "installing" ? 100 : percent ?? undefined}
          >
            <div
              className={[
                styles.progressFill,
                viewPhase.kind === "downloading" && percent === null && styles.progressIndeterminate,
              ].filter(Boolean).join(" ")}
              style={viewPhase.kind === "installing" ? { width: "100%" } : percent !== null ? { width: `${percent}%` } : undefined}
            />
          </div>
        </div>
      )}

      {viewPhase.kind === "error" && (
        <div className={styles.noticeBox} data-tone="bad" role="alert" title={viewPhase.failure.raw || undefined}>
          {describeUpdateFailure(viewPhase.failure)}
        </div>
      )}

      {lastApply && (
        <div className={styles.noticeBox} data-tone={lastApply.applied ? "ok" : "bad"}>
          {lastApply.applied
            ? t("上次更新已生效：{from} → {to}", { from: lastApply.from, to: lastApply.to })
            : lastApply.actual === lastApply.from
              ? t("上次更新未生效：重启后仍是 {version}。{reason}", { version: lastApply.actual, reason: describeUpdateFailure(NOT_APPLIED) })
              : t("上次更新目标为 {to}，但重启后是 {version}。", { to: lastApply.to, version: lastApply.actual })}
        </div>
      )}

      <div className={styles.actionRow}>
        {hintText && <span className={styles.hint}>{hintText}</span>}
        <div className={styles.actions}>
          <Button size="small" className={styles.actionBtn} onClick={() => setWhatsNewOpen(true)}>
            <Sparkles size={13} strokeWidth={1.8} aria-hidden="true" />
            <span>{t("近期更新")}</span>
          </Button>
          <Button size="small" className={styles.actionBtn} onClick={viewPhase.kind === "available" ? openReleasesPage : openFullChangelog}>
            <span>{viewPhase.kind === "available" ? t("打开下载页") : t("完整日志")}</span>
            <ExternalLink size={12} strokeWidth={1.8} aria-hidden="true" />
          </Button>
          {viewPhase.kind === "available" ? (
            <Button size="small" variant="primary" disabled={busy} onClick={() => setConfirmOpen(true)}>
              {t("下载并安装 {version}", { version: viewPhase.version })}
            </Button>
          ) : (
            <Button size="small" disabled={!native || busy} onClick={() => void checkForUpdate()}>
              {viewPhase.kind === "checking"
                ? t("检查中…")
                : viewPhase.kind === "downloading"
                  ? t("下载中…")
                  : viewPhase.kind === "installing"
                    ? t("准备重启")
                    : viewPhase.kind === "error"
                      ? t("重试检查")
                      : t("检查更新")}
            </Button>
          )}
        </div>
      </div>
    </div>
    <WhatsNewDialog
      open={whatsNewOpen}
      onClose={() => setWhatsNewOpen(false)}
      entries={historyEntries}
      currentVersion={version}
    />
    <ConfirmDialog
      open={confirmOpen && viewPhase.kind === "available"}
      title={t("确认下载并安装？")}
      cancelLabel={t("取消")}
      confirmLabel={t("确认更新")}
      busy={busy}
      onCancel={() => setConfirmOpen(false)}
      onConfirm={() => {
        setConfirmOpen(false);
        void installUpdate();
      }}
    >
      <p>
        {viewPhase.kind === "available"
          ? t("将下载 {from} → {to}，校验签名后自动重启应用，配置与数据会保留。", { from: shown, to: viewPhase.version })
          : ""}
      </p>
    </ConfirmDialog>
  </TitledCard>;
}
