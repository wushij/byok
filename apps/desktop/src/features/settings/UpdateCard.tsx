import { useEffect, useState } from "react";
import { getVersion } from "@tauri-apps/api/app";
import { api, type AppInfo } from "../../shared/api";
import { hasNativeAppLifecycle } from "../../shared/native/appLifecycle";
import { TitledCard } from "../../shared/ui/TitledCard";
import { usePendingUpdateOutcome } from "./pendingUpdate";
import { NOT_APPLIED, describeUpdateFailure } from "./updateFailure";
import styles from "./SettingsPage.module.scss";

/**
 * 版本行的显示值。预览环境没有桌面壳，服务端只能报 unknown；那不是读取失败，
 * 而是「当前跑的是前端预览」，所以要单独说明，不能把两种情况混成一个词。
 */
export function versionLabel(version: string | null, native: boolean, readError: string | null): string {
  if (version === null) return readError ? t("读取失败") : t("读取中…");
  return version === "unknown" && !native ? t("开发预览") : version;
}

/**
 * 版本展示卡片。已关闭对原上游仓库的应用内自动更新检查，仅展示当前版本、
 * 正在运行的副本（程序路径与数据目录）与历史升级结果。
 */
export function UpdateCard() {
  const [info, setInfo] = useState<AppInfo | null>(null);
  const [version, setVersion] = useState<string | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  const lastApply = usePendingUpdateOutcome();

  // 原生壳的版本以运行时为准；浏览器预览没有壳，只能读管理 API 的自证信息，
  // 而单独拉起的服务端在那里是 unknown —— 那不是读取失败，是当前跑的是预览。
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const loaded = await api.appInfo().catch(cause => {
        if (!cancelled) setReadError(String(cause));
        return null;
      });
      if (cancelled) return;
      setInfo(loaded);
      const runtime = await (hasNativeAppLifecycle() ? getVersion() : Promise.resolve<string | null>(null))
        .catch(cause => {
          if (!cancelled) setReadError(String(cause));
          return null;
        });
      if (cancelled) return;
      setVersion(runtime ?? loaded?.version ?? null);
    })();
    return () => { cancelled = true; };
  }, []);

  const native = hasNativeAppLifecycle();
  const shown = versionLabel(version, native, readError);

  return <TitledCard title={t("软件版本")}>
    <div className={styles.runtimeRow}>
      <strong>{t("当前版本")}</strong>
      <small title={readError ?? undefined}>{shown}</small>
    </div>
    {info && <>
      <div className={styles.runtimeRow}>
        <strong>{t("可执行文件")}</strong>
        <small title={info.executable_path}>{info.executable_path}</small>
      </div>
      <div className={styles.runtimeRow}>
        <strong>{t("数据目录")}</strong>
        <small title={info.data_dir}>{info.data_dir}</small>
      </div>
    </>}
    <div className={styles.statusRow}>
      <small>{t("已关闭应用内在线更新检查。")}</small>
    </div>
    {lastApply && <div className={styles.statusRow} data-tone={lastApply.applied ? undefined : "bad"}>
      <small>{lastApply.applied
        ? t("上次更新已生效：{from} → {to}", { from: lastApply.from, to: lastApply.to })
        : lastApply.actual === lastApply.from
          ? t("上次更新未生效：重启后仍是 {version}。{reason}", { version: lastApply.actual, reason: describeUpdateFailure(NOT_APPLIED) })
          : t("上次更新目标为 {to}，但重启后是 {version}。", { to: lastApply.to, version: lastApply.actual })}</small>
    </div>}
  </TitledCard>;
}
