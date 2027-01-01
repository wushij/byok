import { useCallback, useEffect, useState } from "react";
import { api, type ExternalUsageSettings, type ExternalUsageStatus } from "../../shared/api";
import { Button } from "../../shared/ui/Button";
import { Checkbox } from "../../shared/ui/Checkbox";
import { ConfirmDialog } from "../../shared/ui/ConfirmDialog";
import { Icon } from "../../shared/ui/Icon";
import { Select } from "../../shared/ui/Select";
import { SourceIcon } from "../../shared/ui/SourceIcon";
import { Switch } from "../../shared/ui/Switch";
import { TitledCard } from "../../shared/ui/TitledCard";
import { useMessage } from "../../shared/ui/message";
import { refreshIcon, trashIcon } from "../../shared/ui/icons";
import controls from "../../shared/ui/Controls.module.scss";
import { formatCompactInteger } from "../../shared/utils/numberFormat";
import {
  EXTERNAL_USAGE_CHECKED_EVENT,
  EXTERNAL_USAGE_UPDATED_EVENT,
  runExternalUsageSync,
} from "../../shared/utils/externalUsageSync";
import { formatRelativeTime } from "../../shared/utils/relativeTime";
import { useI18n } from "../../i18n/store";
import styles from "./ExternalUsageSettingsCard.module.scss";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function ExternalUsageSettingsCard({ visible }: { visible: boolean }) {
  const { locale } = useI18n();
  const message = useMessage();
  const [status, setStatus] = useState<ExternalUsageStatus | null>(null);
  const [saving, setSaving] = useState(false);
  const [syncing, setSyncing] = useState(false);
  const [clearTarget, setClearTarget] = useState<null | "keep" | "reset">(null);

  const load = useCallback(async (signal?: AbortSignal) => {
    try {
      const next = await api.externalUsageStatus(signal);
      setStatus(next);
    } catch {
      /* ignore when offline */
    }
  }, []);

  useEffect(() => {
    if (!visible) return;
    const ctrl = new AbortController();
    void load(ctrl.signal);
    const onChecked = (event: Event) => {
      const ts = (event as CustomEvent<number>).detail;
      if (typeof ts === "number" && Number.isFinite(ts) && ts > 0) {
        setStatus(prev => (prev ? { ...prev, last_synced_at_ms: Math.max(prev.last_synced_at_ms ?? 0, ts) } : prev));
      }
    };
    const onUpdated = () => { void load(); };
    window.addEventListener(EXTERNAL_USAGE_CHECKED_EVENT, onChecked);
    window.addEventListener(EXTERNAL_USAGE_UPDATED_EVENT, onUpdated);
    return () => {
      ctrl.abort();
      window.removeEventListener(EXTERNAL_USAGE_CHECKED_EVENT, onChecked);
      window.removeEventListener(EXTERNAL_USAGE_UPDATED_EVENT, onUpdated);
    };
  }, [visible, load]);

  const updateSettings = async (next: ExternalUsageSettings, triggerFirstScan = false) => {
    try {
      setSaving(true);
      const saved = await api.setExternalUsageSettings(next);
      setStatus(prev => (prev ? {
        ...prev,
        settings: saved,
        sources: prev.sources.map(src => ({
          ...src,
          enabled: saved.enabled_sources.includes(src.id),
        })),
      } : prev));
      window.dispatchEvent(new Event(EXTERNAL_USAGE_UPDATED_EVENT));
      // 开启总开关或新勾选已适配工具时立即触发一次静默首扫，避免干等下一轮定时器。
      if (triggerFirstScan && saved.enabled) {
        void runExternalUsageSync({ silent: true, force: true }).then(() => load());
      }
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const toggleSource = (sourceId: string, enabled: boolean) => {
    if (!status) return;
    const src = status.sources.find(item => item.id === sourceId);
    const set = new Set(status.settings.enabled_sources);
    if (enabled) set.add(sourceId);
    else set.delete(sourceId);
    const shouldScan = enabled && Boolean(src?.implemented) && status.settings.enabled;
    void updateSettings({ ...status.settings, enabled_sources: [...set] }, shouldScan);
  };

  const batchSelect = (mode: "all" | "detected" | "none") => {
    if (!status) return;
    const nextIds = mode === "all"
      ? status.sources.filter(s => s.implemented).map(s => s.id)
      : mode === "detected"
        ? status.sources.filter(s => s.detected && s.implemented).map(s => s.id)
        : [];
    const shouldScan = mode !== "none" && status.settings.enabled && nextIds.length > 0;
    void updateSettings({ ...status.settings, enabled_sources: nextIds }, shouldScan);
  };

  const syncNow = async () => {
    try {
      setSyncing(true);
      const report = await runExternalUsageSync({ silent: false, force: true });
      await load();
      if (!report) return;
      if (report.busy_skipped) {
        message(t("后台正在同步中，请稍后再试"));
        return;
      }
      message(
        t("同步完成：扫描 {files} 个文件 · 新增 {inserted} 条 · 去重 {dedup} · BYOK 重合跳过 {shadowed}", {
          files: report.scanned_files,
          inserted: report.inserted,
          dedup: report.dedup_skipped,
          shadowed: report.shadowed,
        }),
      );
    } catch (cause) {
      message.error(cause);
    } finally {
      setSyncing(false);
    }
  };

  const confirmClear = async () => {
    if (!clearTarget || syncing) return;
    const reset = clearTarget === "reset";
    try {
      setSaving(true);
      await api.clearExternalUsage(reset);
      setClearTarget(null);
      await load();
      window.dispatchEvent(new Event(EXTERNAL_USAGE_UPDATED_EVENT));
      message(reset ? t("已清空外部用量记录并重置游标") : t("已清空外部用量记录"));
    } catch (cause) {
      message.error(cause);
    } finally {
      setSaving(false);
    }
  };

  const settings = status?.settings;
  const detectedImplementedCount = status?.sources.filter(s => s.detected && s.implemented).length ?? 0;

  return (
    <>
      <ConfirmDialog
        open={clearTarget !== null}
        destructive
        title={clearTarget === "reset" ? t("清空并重置游标？") : t("清空外部用量记录？")}
        cancelLabel={t("取消")}
        confirmLabel={t("确认清空")}
        busy={saving}
        onCancel={() => setClearTarget(null)}
        onConfirm={() => void confirmClear()}
      >
        <p>
          {clearTarget === "reset"
            ? t("将删除所有已同步的外部用量记录与扫描游标，不影响 BYOK 自身调用记录；下次同步将重新全量扫描。")
            : t("仅删除外部用量记录与小时聚合，不影响 BYOK 自身调用记录；保留游标避免自动重新导入。")}
        </p>
      </ConfirmDialog>

      <TitledCard
        title={t("外部 Agent 用量同步")}
        description={t("默认关闭；增量同步其他 AI 工具的 Token 与耗时（不读正文，BYOK 自动去重）")}
        action={
          settings ? (
            <Switch
              checked={settings.enabled}
              disabled={saving}
              label={t("开启外部 Agent 用量同步")}
              onChange={enabled => void updateSettings({ ...settings, enabled }, enabled && !settings.enabled)}
            />
          ) : null
        }
      >
        <div className={styles.body}>
          {settings && status && (
            <>
              <div className={styles.controlsRow}>
                <div className={styles.controlItem}>
                  <span>{t("前台自动扫描")}</span>
                  <div className={styles.selectBox}>
                    <Select
                      ariaLabel={t("前台自动扫描")}
                      value={String(settings.foreground_sync_interval_seconds ?? 5)}
                      options={[
                        { value: "2", label: t("每 2 秒") },
                        { value: "5", label: t("每 5 秒") },
                        { value: "10", label: t("每 10 秒") },
                        { value: "30", label: t("每 30 秒") },
                        { value: "60", label: t("每 60 秒") },
                        { value: "0", label: t("关闭") },
                      ]}
                      onChange={value => void updateSettings({ ...settings, foreground_sync_interval_seconds: Number(value) })}
                    />
                  </div>
                </div>

                <div className={styles.controlItem}>
                  <span>{t("后台兜底周期")}</span>
                  <div className={styles.selectBox}>
                    <Select
                      ariaLabel={t("后台兜底周期")}
                      value={String(settings.sync_interval_minutes)}
                      options={[
                        { value: "5", label: t("每 5 分钟") },
                        { value: "10", label: t("每 10 分钟") },
                        { value: "30", label: t("每 30 分钟") },
                        { value: "0", label: t("仅手动同步") },
                      ]}
                      onChange={value => void updateSettings({ ...settings, sync_interval_minutes: Number(value) })}
                    />
                  </div>
                </div>

                <span className={styles.controlDivider} aria-hidden="true" />

                <div className={styles.mergeCheck}>
                  <Checkbox
                    checked={settings.merge_into_overview}
                    disabled={saving}
                    label={t("合并到概览与调用统计")}
                    onChange={checked => void updateSettings({ ...settings, merge_into_overview: checked })}
                  />
                </div>

                <span className={styles.spacer} />

                <Button size="small" disabled={syncing || saving} onClick={() => void syncNow()}>
                  <Icon icon={refreshIcon} size="0.95em" className={syncing || status.syncing ? controls.spin : undefined} />
                  <span>{syncing || status.syncing ? t("同步中…") : t("立即同步")}</span>
                </Button>
              </div>

              <div className={styles.summaryBar}>
                <span>
                  {t("上次同步：{time}", {
                    time: status.last_synced_at_ms ? formatRelativeTime(status.last_synced_at_ms, locale) : t("尚未同步"),
                  })}
                </span>
                <span>
                  {t("已索引 {files} 个文件 · 有效 {rows} 条 · BYOK 重合去重 {shadowed} 条 · 约 {size}", {
                    files: status.storage.files,
                    rows: formatCompactInteger(status.storage.rows),
                    shadowed: formatCompactInteger(status.storage.shadowed_rows),
                    size: formatBytes(status.storage.estimated_bytes),
                  })}
                </span>
                <div className={styles.clearActions}>
                  <button
                    type="button"
                    className={styles.linkBtn}
                    disabled={saving || (status.storage.rows === 0 && status.storage.shadowed_rows === 0)}
                    onClick={() => setClearTarget("keep")}
                  >
                    <Icon icon={trashIcon} size="0.9em" />
                    <span>{t("仅删除记录")}</span>
                  </button>
                  <button
                    type="button"
                    className={styles.linkBtn}
                    disabled={saving || status.storage.files === 0}
                    onClick={() => setClearTarget("reset")}
                  >
                    <span>{t("清空并重扫")}</span>
                  </button>
                </div>
              </div>

              <div className={styles.batchBar}>
                <span className={styles.batchLabel}>{t("工具独立开关（{count} 项）", { count: status.sources.length })}</span>
                <div className={styles.batchBtns}>
                  <Button size="small" disabled={saving} onClick={() => batchSelect("detected")}>
                    {t("开启本机已发现 ({count})", { count: detectedImplementedCount })}
                  </Button>
                  <Button size="small" disabled={saving} onClick={() => batchSelect("all")}>
                    {t("全部开启")}
                  </Button>
                  <Button size="small" disabled={saving} onClick={() => batchSelect("none")}>
                    {t("全部关闭")}
                  </Button>
                </div>
              </div>

              <div className={styles.grid}>
                {status.sources.map(src => (
                  <div
                    key={src.id}
                    className={styles.sourceTile}
                    data-detected={src.detected || undefined}
                    data-disabled={!src.implemented || undefined}
                  >
                    <div className={styles.sourceInfo}>
                      <div className={styles.sourceTitleRow}>
                        <span className={styles.sourceBadge} aria-hidden="true">
                          <SourceIcon sourceId={src.id} size="1.15em" className={styles.sourceGlyph} />
                        </span>
                        <span className={styles.sourceName}>{src.label}</span>
                        {!src.implemented && (
                          <span className={styles.statePill} data-tone="idle">{t("待适配")}</span>
                        )}
                        {src.implemented && src.detected && (
                          <span className={styles.statePill} data-tone="ok">
                            {t("已发现")}
                          </span>
                        )}
                        {src.implemented && !src.detected && (
                          <span className={styles.statePill} data-tone="idle">{t("未安装")}</span>
                        )}
                      </div>
                      <span className={styles.sourceMeta} title={src.root_hint}>
                        {src.calls > 0
                          ? t("{calls} 条 · {files} 文件", { calls: formatCompactInteger(src.calls), files: src.synced_files })
                          : src.detected_files > 0
                            ? t("探测到 {count} 个日志文件", { count: src.detected_files })
                            : src.root_hint}
                      </span>
                    </div>
                    <Switch
                      checked={src.implemented && src.enabled}
                      disabled={saving || !src.implemented}
                      label={src.label}
                      onChange={checked => toggleSource(src.id, checked)}
                    />
                  </div>
                ))}
              </div>
            </>
          )}
        </div>
      </TitledCard>
    </>
  );
}
